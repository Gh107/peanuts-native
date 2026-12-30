// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Streaming container and oversized media/blob tests across NUP, RomFS, and PFS0.

use std::io::Cursor;

use sha2::{Digest, Sha256};

use archives::nup::{build_nup, NupBuildPackage, NupPackageKind, NupReader, NupSubtree};
use archives::pfs0::{build_pfs0, Pfs0Reader};
use archives::romfs::{build_romfs, RomFsReader};
use archives::sarc::build_sarc;
use archives::uepak::{
    build_shader_code_archive_v2, build_uepak_v11, ShaderArchiveV2BuildMap,
    ShaderArchiveV2BuildShader, ShaderArchiveV2Payload, UePakBuildCompression, UePakBuildEntry,
};
use archives::unityfs::{
    build_serialized_file, build_synthetic_shader_v17, build_synthetic_subprogram,
    build_unityfs_bundle, SynthSerializedObject, SynthSerializedType, UnityFsBuildOptions,
    UnityFsCompression, CLASS_SHADER,
};
use shader_split::synth::{
    build_bnsh, build_glslc_single, build_nvn_ctl, build_nvn_gfx_code,
};
use shader_split::{
    scan_nup_subtree, scan_nup_subtree_prefixed, scan_pfs0, scan_switch_romfs, ShaderCollector,
    ShaderStage, SplitConfig, SplitError,
};

const SMALL_MAX_BLOB: usize = 64 * 1024;

fn build_lslg_record(tag: &[u8; 2], ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut rec = Vec::new();
    rec.extend_from_slice(b"LSLG");
    rec.extend_from_slice(tag);
    rec.extend_from_slice(b"TestShader\0\0");
    rec.extend_from_slice(&(code.len() as u32).to_le_bytes());
    rec.extend_from_slice(code);
    rec.extend_from_slice(&(ctl.len() as u32).to_le_bytes());
    rec.extend_from_slice(ctl);
    rec.extend_from_slice(&[0u8; 24]);
    rec
}

fn build_unity_pre2019_prog(ctl: &[u8], code: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 0x10 + ctl.len() + code.len()];
    out[8..12].copy_from_slice(&(ctl.len() as i32).to_le_bytes());
    out[12..16].copy_from_slice(&(code.len() as i32).to_le_bytes());
    out[0x10..0x10 + ctl.len()].copy_from_slice(ctl);
    out[0x10 + ctl.len()..].copy_from_slice(code);
    out
}

fn build_oversized_ue_pak() -> Vec<u8> {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x1111_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 101);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x2222_0002]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 102);

    let lslg_vs = build_lslg_record(b"SV", &vs_ctl, &vs_code);
    let lslg_ps = build_lslg_record(b"SP", &ps_ctl, &ps_code);
    let ushader = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x11; 20],
            shader_indices: vec![0, 1],
        }],
        &[
            ShaderArchiveV2BuildShader {
                hash: [0xA1; 20],
                frequency: 0,
                payload: ShaderArchiveV2Payload::Stored(&lslg_vs),
            },
            ShaderArchiveV2BuildShader {
                hash: [0xA2; 20],
                frequency: 3,
                payload: ShaderArchiveV2Payload::Stored(&lslg_ps),
            },
        ],
    );

    // Three 40 KiB non-shader assets push total .pak size above SMALL_MAX_BLOB (64 KiB)
    // while keeping each individual entry below the per-entry read cap.
    let pad_asset = vec![0x5Au8; 40 * 1024];
    let pak = build_uepak_v11(
        "../../../BmGame/",
        &[
            UePakBuildEntry {
                path: "Content/ShaderArchive-Main.ushaderbytecode",
                data: &ushader,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            },
            UePakBuildEntry {
                path: "Content/Textures/Tex0.uasset",
                data: &pad_asset,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            },
            UePakBuildEntry {
                path: "Content/Textures/Tex1.uasset",
                data: &pad_asset,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            },
            UePakBuildEntry {
                path: "Content/Textures/Tex2.uasset",
                data: &pad_asset,
                compression: UePakBuildCompression::None,
                encrypted: false,
                block_size: 0,
            },
        ],
        &[],
        false,
        None,
    )
    .unwrap();
    assert!(pak.len() > SMALL_MAX_BLOB);
    pak
}

fn build_oversized_unityfs_bundle() -> Vec<u8> {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x3333_0003]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 201);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x4444_0004]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 202);

    let sp_vs = build_synthetic_subprogram(
        201608170,
        1,
        &[],
        &[],
        &build_unity_pre2019_prog(&vs_ctl, &vs_code),
    );
    let sp_ps = build_synthetic_subprogram(
        201608170,
        2,
        &[],
        &[],
        &build_unity_pre2019_prog(&ps_ctl, &ps_code),
    );
    let (tree17, hash17, shader_payload) =
        build_synthetic_shader_v17("Custom/Streamed", 18, &sp_vs, &sp_ps, true);

    let sf17 = build_serialized_file(
        17,
        true,
        "2018.4.2f1",
        true,
        &[SynthSerializedType {
            class_id: CLASS_SHADER,
            type_hash: hash17,
            tree: Some(tree17),
        }],
        &[SynthSerializedObject {
            path_id: 1,
            type_index: 0,
            payload: shader_payload,
        }],
    )
    .unwrap();

    let ress_junk = vec![0x7Eu8; 96 * 1024];
    let bundle = build_unityfs_bundle(
        &UnityFsBuildOptions {
            format: 8,
            info_compression: UnityFsCompression::None,
            block_compression: UnityFsCompression::None,
            blocks_info_at_end: true,
            pad_block_start: false,
            block_size: 32 * 1024,
            ..Default::default()
        },
        &[
            ("archive:/CAB-1/big.resS", &ress_junk),
            ("archive:/CAB-1/sf17", &sf17),
        ],
    )
    .unwrap();
    assert!(bundle.len() > SMALL_MAX_BLOB);
    bundle
}

#[test]
fn small_raw_nup_probes_read_each_extent_once() {
    use std::io::{Read, Seek, SeekFrom};

    struct CountPayload {
        image: Cursor<Vec<u8>>,
        blob: u64,
        bytes: usize,
    }
    impl Read for CountPayload {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.image.read(buf)?;
            self.bytes += n.min(self.image.position().saturating_sub(self.blob) as usize);
            Ok(n)
        }
    }
    impl Seek for CountPayload {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.image.seek(pos)
        }
    }

    let payload = [0x55; 4096];
    let image = build_nup(&[NupBuildPackage {
        title_id: 1, version: 0, kind: NupPackageKind::Base, flags: 0,
        exefs: &[], romfs: &[
            ("asset.bin", &payload),
            ("sound/SE.KTSL2STBIN", &vec![0x55; SMALL_MAX_BLOB + 1]),
            ("sound/bgm.ktsl2stbin", &payload),
        ],
    }]);
    let blob = u64::from_le_bytes(image[56..64].try_into().unwrap());
    let mut nup = NupReader::open(CountPayload { image: Cursor::new(image), blob, bytes: 0 }).unwrap();
    let pkg = nup.packages()[0].clone();
    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut collector, SMALL_MAX_BLOB).unwrap();
    assert_eq!(nup.into_inner().bytes, payload.len());
}

#[test]
fn nup_streams_oversized_ue_pak_unityfs_and_skips_tfc_media() {
    let pak = build_oversized_ue_pak();
    let unityfs = build_oversized_unityfs_bundle();

    // Oversized .ushaderbytecode v2 (> SMALL_MAX_BLOB total, each shader record < SMALL_MAX_BLOB).
    let mut big_sh_records = Vec::new();
    for i in 0..5u32 {
        let words = vec![0x5000_0000 + i; 4096];
        let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &words);
        let ctl = build_nvn_ctl(code.len() as u32, None, 0, 300 + i);
        big_sh_records.push(build_lslg_record(b"SV", &ctl, &code));
    }
    let big_sh_entries: Vec<ShaderArchiveV2BuildShader<'_>> = big_sh_records
        .iter()
        .enumerate()
        .map(|(idx, rec)| ShaderArchiveV2BuildShader {
            hash: [0xB0 + idx as u8; 20],
            frequency: 0,
            payload: ShaderArchiveV2Payload::Stored(rec),
        })
        .collect();
    let big_ushader = build_shader_code_archive_v2(
        &[ShaderArchiveV2BuildMap {
            hash: [0x22; 20],
            shader_indices: (0..big_sh_entries.len() as u32).collect(),
        }],
        &big_sh_entries,
    );
    assert!(big_ushader.len() > SMALL_MAX_BLOB);

    // Oversized SARC (> SMALL_MAX_BLOB total, each member < SMALL_MAX_BLOB).
    let sarc_vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x6666_0006]);
    let sarc_vs_ctl = build_nvn_ctl(sarc_vs_code.len() as u32, None, 0, 401);
    let sarc_bnsh = build_bnsh(&[&[(ShaderStage::Vs, &sarc_vs_ctl, &sarc_vs_code)]]);
    let sarc_pad = vec![0x33u8; 40 * 1024];
    let big_sarc = build_sarc(&[
        ("pad0.bin", &sarc_pad),
        ("pad1.bin", &sarc_pad),
        ("fx.bnsh", &sarc_bnsh),
    ]);
    assert!(big_sarc.len() > SMALL_MAX_BLOB);

    // Sibling loose shader file and oversized non-shader media files (.tfc, .BK2, .wem).
    let loose_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x7777_0007]);
    let loose_ctl = build_nvn_ctl(loose_code.len() as u32, None, 0, 501);
    let loose_dksh = build_glslc_single(&loose_ctl, &loose_code);
    let oversized_media = vec![0x99u8; 96 * 1024];

    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0002_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[
            ("BmGame/CookedSwitch/CharTextures.tfc", &oversized_media),
            ("BmGame/CookedSwitch/Intro.BK2", &oversized_media),
            ("BmGame/CookedSwitch/Audio.wem", &oversized_media),
            ("BmGame/CookedSwitch/pakchunk0.pak", &pak),
            ("BmGame/CookedSwitch/Archive.ushaderbytecode", &big_ushader),
            ("Data/StreamingAssets/streamed.bundle", &unityfs),
            ("Pack/big.sarc", &big_sarc),
            ("Shader/Sibling.dksh", &loose_dksh),
        ],
    }]);

    let mut nup = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut collector, SMALL_MAX_BLOB).unwrap();

    // 2 (pak) + 2 (unityfs) + 5 (big_ushader) + 1 (sarc) + 1 (sibling) = 11 unique shaders.
    assert_eq!(collector.unique_count(), 11);
}

#[test]
fn romfs_streams_oversized_containers_and_skips_tfc() {
    let pak = build_oversized_ue_pak();
    let unityfs = build_oversized_unityfs_bundle();
    let tfc = vec![0x44u8; 96 * 1024];

    let romfs_img = build_romfs(&[
        ("BmGame/CookedSwitch/Textures.tfc", &tfc),
        ("BmGame/CookedSwitch/pakchunk0.pak", &pak),
        ("Data/streamed.bundle", &unityfs),
    ]);
    let mut romfs = RomFsReader::open(Cursor::new(&romfs_img)).unwrap();
    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_switch_romfs(&mut romfs, &mut collector, SMALL_MAX_BLOB).unwrap();

    assert_eq!(collector.unique_count(), 4);
}

#[test]
fn oversized_unknown_blob_fails_closed_across_containers() {
    let unknown_blob = vec![0xABu8; 96 * 1024];

    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0003_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Mystery/giant_custom.bin", &unknown_blob)],
    }]);
    let mut nup = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut c_nup = ShaderCollector::new(SplitConfig::default());
    let err_nup = scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut c_nup, SMALL_MAX_BLOB);
    assert!(matches!(err_nup, Err(SplitError::MalformedContainer { .. })));

    let romfs_img = build_romfs(&[("Mystery/giant_custom.dat", &unknown_blob)]);
    let mut romfs = RomFsReader::open(Cursor::new(&romfs_img)).unwrap();
    let mut c_rom = ShaderCollector::new(SplitConfig::default());
    let err_rom = scan_switch_romfs(&mut romfs, &mut c_rom, SMALL_MAX_BLOB);
    assert!(matches!(err_rom, Err(SplitError::MalformedContainer { .. })));

    let pfs0_img = build_pfs0(&[("giant_custom.bin", &unknown_blob)]);
    let mut pfs0 = Pfs0Reader::open(Cursor::new(&pfs0_img)).unwrap();
    let mut c_pfs = ShaderCollector::new(SplitConfig::default());
    let err_pfs = scan_pfs0(&mut pfs0, "main", &mut c_pfs, SMALL_MAX_BLOB);
    assert!(matches!(err_pfs, Err(SplitError::MalformedContainer { .. })));
}

#[test]
fn nup_subtree_prefixed_tags_addon_sources() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x8888_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 601);
    let addon_dksh = build_glslc_single(&vs_ctl, &vs_code);

    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[0x8888_0002]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 602);
    let shared_dksh = build_glslc_single(&ps_ctl, &ps_code);

    let nup_img = build_nup(&[
        NupBuildPackage {
            title_id: 0x0100_0000_0004_0000,
            version: 0,
            kind: NupPackageKind::Base,
            flags: 0,
            exefs: &[],
            romfs: &[("Shader/Shared.dksh", &shared_dksh)],
        },
        NupBuildPackage {
            title_id: 0x0100_0000_0004_1008,
            version: 0,
            kind: NupPackageKind::Addon,
            flags: 0,
            exefs: &[],
            romfs: &[
                ("Shader/AddonOnly.dksh", &addon_dksh),
                ("Shader/Shared.dksh", &shared_dksh),
            ],
        },
    ]);

    let mut nup = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let base_pkg = nup.select_package("base").unwrap().clone();
    let addon_pkg = nup
        .packages()
        .iter()
        .find(|p| p.kind == NupPackageKind::Addon)
        .unwrap()
        .clone();

    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &base_pkg, NupSubtree::Romfs, &mut collector, SMALL_MAX_BLOB).unwrap();
    scan_nup_subtree_prefixed(
        &mut nup,
        &addon_pkg,
        NupSubtree::Romfs,
        Some("/aoc/8"),
        &mut collector,
        SMALL_MAX_BLOB,
    )
    .unwrap();

    assert_eq!(collector.unique_count(), 2);
    let sources: Vec<&str> = collector
        .unique_shaders()
        .values()
        .map(|s| s.source.as_str())
        .collect();
    assert!(sources.iter().any(|s| s.starts_with("/aoc/8/Shader/AddonOnly.dksh#")));
    assert!(sources.iter().any(|s| s.starts_with("/Shader/Shared.dksh#")));
    assert!(!sources.iter().any(|s| s.starts_with("/aoc/8/Shader/Shared.dksh")));
}

fn encode_zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x40]);
    let max_block = 128 * 1024;
    if payload.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
        return out;
    }
    let mut off = 0usize;
    while off < payload.len() {
        let len = (payload.len() - off).min(max_block);
        let is_last = u32::from(off + len == payload.len());
        let hdr = is_last | ((len as u32) << 3);
        out.extend_from_slice(&hdr.to_le_bytes()[..3]);
        out.extend_from_slice(&payload[off..off + len]);
        off += len;
    }
    out
}

#[test]
fn nup_zstd_entry_decompresses_and_extracts_shaders() {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x9999_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 610);
    let mut dksh = build_glslc_single(&vs_ctl, &vs_code);
    dksh.resize(256 * 1024 + 17, 0); // Several input fills and Zstd blocks.
    let zstd_dksh = encode_zstd_raw_frame(&dksh);

    let mut nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0004_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Shader/Compressed.dksh", &zstd_dksh)],
    }]);

    let toc_offset = u64::from_le_bytes(nup_img[8..16].try_into().unwrap()) as usize;
    let toc_size = u64::from_le_bytes(nup_img[16..24].try_into().unwrap()) as usize;
    let npk = u32::from_le_bytes(nup_img[toc_offset + 4..toc_offset + 8].try_into().unwrap()) as usize;
    let nd = u64::from_le_bytes(nup_img[toc_offset + 8..toc_offset + 16].try_into().unwrap()) as usize;
    let nf = u64::from_le_bytes(nup_img[toc_offset + 16..toc_offset + 24].try_into().unwrap()) as usize;
    assert_eq!(nf, 1);

    // Patch file record #0: uncompressed size = dksh.len(), sha256 = sha256(dksh), codec = Zstd (1).
    let file_rec = toc_offset + 0x30 + npk * 0x40 + nd * 0x18;
    nup_img[file_rec + 8..file_rec + 16].copy_from_slice(&(dksh.len() as u64).to_le_bytes());
    let raw_sha: [u8; 32] = Sha256::digest(&dksh).into();
    nup_img[file_rec + 32..file_rec + 64].copy_from_slice(&raw_sha);
    nup_img[file_rec + 64] = 1;

    let toc_sha: [u8; 32] = Sha256::digest(&nup_img[toc_offset..toc_offset + toc_size]).into();
    nup_img[24..56].copy_from_slice(&toc_sha);

    let mut nup = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut collector, zstd_dksh.len()).unwrap();
    assert_eq!(collector.unique_count(), 1);
    let shader = collector.unique_shaders().values().next().unwrap();
    assert!(shader.source.starts_with("/Shader/Compressed.dksh#GLSLC@"));
}

fn scan_cmp(frame: &[u8], max: usize) -> Result<ShaderCollector, SplitError> {
    let image = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0004_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Shader/Test.CMP", frame)],
    }]);
    let mut nup = NupReader::open(Cursor::new(image)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut out = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut out, max)?;
    Ok(out)
}

#[test]
fn cmp_frames_preserve_embedded_shader_keys_and_offsets() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x9999_0001]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 610);
    let mut payload = vec![0; 16];
    payload.extend(build_bnsh(&[&[(ShaderStage::Vs, &ctl, &code)]]));
    let raw = scan_cmp(&payload, payload.len()).unwrap();
    assert_eq!(raw.unique_count(), 1);
    let mut zstd = (payload.len() as u32).to_le_bytes().to_vec();
    zstd.extend(encode_zstd_raw_frame(&payload));
    let mut lz4 = (payload.len() as u32).to_le_bytes().to_vec();
    lz4.extend([4, 34, 77, 24, 96, 64, 130]);
    let block = archives::compress_lz4_block(&payload);
    lz4.extend((block.len() as u32).to_le_bytes());
    lz4.extend(block);
    lz4.extend([0; 4]);
    assert!(lz4.len() < payload.len());
    assert!(scan_cmp(&lz4, payload.len() - 1).is_err());
    for mut frame in [zstd, lz4] {
        let limit = frame.len().max(payload.len());
        let got = scan_cmp(&frame, limit).unwrap();
        assert_eq!(got.unique_count(), 1);
        let (key, expected) = raw.unique_shaders().iter().next().unwrap();
        let shader = &got.unique_shaders()[key];
        assert_eq!(shader.source, expected.source);
        assert!(shader.source.starts_with("/Shader/Test.CMP#BNSH@0x10"));
        let mut sibling = ShaderCollector::new(SplitConfig::default());
        shader_split::scan_blob(&frame, "/lyt/test.cmpbin", &mut sibling).unwrap();
        assert!(sibling.unique_shaders().contains_key(key));
        frame[0] ^= 1;
        // A word before a frame in an unrelated file may be a hash instead of a size.
        shader_split::scan_blob(&frame, "/other/test.quad", &mut sibling).unwrap();
        assert!(scan_cmp(&frame, limit).is_err());
        frame[0] ^= 1;
        frame.pop();
        assert!(scan_cmp(&frame, limit).is_err());
    }
}

fn shader_pair(seed: u32) -> Vec<u8> {
    let vs = build_nvn_gfx_code(ShaderStage::Vs, 0, &[seed, seed + 1]);
    let vc = build_nvn_ctl(vs.len() as u32, None, 0, seed + 10);
    let ps = build_nvn_gfx_code(ShaderStage::Ps, 1, &[seed + 2, seed + 3]);
    let pc = build_nvn_ctl(ps.len() as u32, None, 0, seed + 20);
    build_bnsh(&[&[(ShaderStage::Vs, &vc, &vs), (ShaderStage::Ps, &pc, &ps)]])
}

fn framed_pair(seed: u32) -> Vec<u8> {
    wrap_cmp(&shader_pair(seed))
}

fn wrap_cmp(data: &[u8]) -> Vec<u8> {
    let mut frame = (data.len() as u32).to_le_bytes().to_vec();
    frame.extend(encode_zstd_raw_frame(data));
    frame
}

fn scan_batch(files: &[(String, Vec<u8>)], workers: usize) -> Result<shader_split::SplitOutput, SplitError> {
    let romfs: Vec<_> = files.iter().map(|(path, data)| (path.as_str(), data.as_slice())).collect();
    let image = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0004_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &romfs,
    }]);
    let mut nup = NupReader::open(Cursor::new(image)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut out = ShaderCollector::new(SplitConfig::default());
    // A later base copy must replace the earlier DLC copy, including across batches.
    for prefix in [Some("/aoc/3"), None] {
        shader_split::scan_nup_subtree_with_workers(
            &mut nup, &pkg, NupSubtree::Romfs, prefix, &mut out, 16 << 20, workers,
        )?;
    }
    assert_eq!(out.seen_count(), 4 * files.len());
    out.finalize()
}

#[test]
fn parallel_nup_matches_serial_across_batches_and_dlc() {
    let mut files: Vec<_> = (0..37).rev()
        .map(|i| (format!("assets/{i:02}.cmp"), framed_pair(200 + i % 5)))
        .collect();
    // An unrelated file between batches must still be processed in sorted order.
    files.push(("assets/13a.bin".into(), shader_pair(300)));
    let serial = scan_batch(&files, 1).unwrap();
    assert_eq!(serial.pairs.len(), 6);
    assert!(serial.rows.iter().all(|r| !r.source.starts_with("/aoc/")));
    for workers in [2, 4, 32] {
        let actual = scan_batch(&files, workers).unwrap();
        assert_eq!(actual.shaders, serial.shaders);
        assert_eq!(actual.rows, serial.rows);
        assert_eq!(actual.order, serial.order);
        assert_eq!(actual.facts, serial.facts);
        assert_eq!(actual.pairs, serial.pairs);
        assert_eq!(actual.pso_pairs, serial.pso_pairs);
        assert_eq!(actual.spirv, serial.spirv);
    }
}

#[test]
fn parallel_nup_reports_first_bad_frame_in_path_order() {
    let mut files: Vec<_> = (0..8)
        .map(|i| (format!("assets/{i}.cmpbin"), framed_pair(200 + i)))
        .collect();
    for i in [2, 6] {
        files[i].1[0] ^= 1;
    }
    let error = scan_batch(&files, 1).unwrap_err().to_string();
    assert_eq!(scan_batch(&files, 4).unwrap_err().to_string(), error);
}

#[test]
fn parallel_nup_preserves_nested_frame_depth_and_raw_shaders() {
    let mut files = vec![
        ("a.cmp".into(), framed_pair(110)),
        ("b.cmp".into(), wrap_cmp(&encode_zstd_raw_frame(&shader_pair(120)))),
        ("c.bnsh".into(), shader_pair(130)),
    ];
    let serial = scan_batch(&files, 1).unwrap();
    let parallel = scan_batch(&files, 4).unwrap();
    assert_eq!(parallel.shaders, serial.shaders);
    assert_eq!(parallel.pairs, serial.pairs);

    let mut nested = shader_pair(120);
    for _ in 0..32 {
        nested = encode_zstd_raw_frame(&nested);
    }
    files[1].1 = wrap_cmp(&nested);
    let error = scan_batch(&files, 1).unwrap_err().to_string();
    assert!(error.contains("nested more than"), "{error}");
    assert_eq!(scan_batch(&files, 4).unwrap_err().to_string(), error);
}

fn scan_linkdata(table: &[u8], data: &[u8], workers: usize, limit: usize) -> Result<shader_split::SplitOutput, SplitError> {
    let image = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0004_0000, version: 0, kind: NupPackageKind::Base, flags: 0,
        exefs: &[], romfs: &[("assets/DATA0.bin", table), ("assets/DATA1.bin", data)],
    }]);
    let mut nup = NupReader::open(Cursor::new(image)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut out = ShaderCollector::new(SplitConfig::default());
    shader_split::scan_nup_subtree_with_workers(
        &mut nup, &pkg, NupSubtree::Romfs, None, &mut out, limit, workers,
    )?;
    out.finalize()
}

fn kt_chunks(first: &[u8], last: &[u8]) -> Vec<u8> {
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(first, 1);
    let mut result = Vec::new();
    for word in [65536, 2, first.len() + last.len(), compressed.len() + 4, last.len()] {
        result.extend((word as u32).to_le_bytes());
    }
    result.resize(128, 0);
    result.extend((compressed.len() as u32).to_le_bytes());
    result.extend(compressed);
    result.resize(result.len().next_multiple_of(128), 0);
    result.extend(last);
    result
}

#[test]
fn linkdata_scans_raw_and_chunked_entries_above_file_limit_in_order() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[123]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 445);
    let shader = build_glslc_single(&ctl, &code);
    let mut block = vec![0; 65536];
    block[..shader.len()].copy_from_slice(&shader);
    let chunked = kt_chunks(&block, &[1, 2, 3]);
    let mut data = vec![0; 130000];
    let mut table = vec![0; 32]; // Empty slots retain the subsequent entry numbers.
    for i in 0..20 {
        let (entry, plain, compressed) = if i % 2 == 0 {
            (&chunked, 65539, 1)
        } else {
            (&shader, shader.len(), 0)
        };
        for n in [data.len(), plain, entry.len(), compressed] {
            table.extend((n as u64).to_le_bytes());
        }
        data.extend(entry);
    }
    let serial = scan_linkdata(&table, &data, 1, 70000).unwrap();
    assert_eq!(serial.shaders.len(), 1);
    assert!(serial.rows[0].source.starts_with("/assets/DATA1.bin#1"));
    let parallel = scan_linkdata(&table, &data, 4, 70000).unwrap();
    assert_eq!(parallel.rows, serial.rows);
    assert_eq!(parallel.shaders, serial.shaders);
    assert!(scan_linkdata(&table, &data, 4, 65536).is_err());
    data[130000 + 132] ^= 1;
    assert!(scan_linkdata(&table, &data, 4, 70000).is_err());
    table[32..40].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(scan_linkdata(&table, &data, 4, 70000).is_err());
}

#[test]
fn linkdata_rejects_truncated_or_oversized_chunks() {
    let mut data = kt_chunks(&vec![0; 65536], &[1, 2, 3]);
    let table: Vec<_> = [0, 65539, data.len() as u64, 1].into_iter().flat_map(u64::to_le_bytes).collect();
    data[128..132].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(scan_linkdata(&table, &data, 2, 70000).is_err());
    data[8..12].copy_from_slice(&100000u32.to_le_bytes());
    assert!(scan_linkdata(&table, &data, 2, 70000).is_err());
    assert!(scan_linkdata(&table[..31], &data, 2, 70000).is_err());
}

#[test]
fn nonconsecutive_variations_keep_the_last_key_of_each_stage() {
    let mut out = ShaderCollector::new(SplitConfig::default());
    let mut add = |source: &str, stage: ShaderStage, seed: u32| {
        let code = build_nvn_gfx_code(stage, u32::from(stage == ShaderStage::Ps), &[seed]);
        let ctl = build_nvn_ctl(code.len() as u32, None, 0, seed);
        out.push(shader_split::ExtractedShader { source: source.into(), stage, ctl, code }).unwrap()
    };
    add("a#var1", ShaderStage::Vs, 1);
    let ps = add("a#var1", ShaderStage::Ps, 2);
    add("other#var7", ShaderStage::Vs, 3);
    add("a#var1", ShaderStage::Vs, 4);
    let vs = add("a#var1", ShaderStage::Vs, 5);
    assert_eq!(out.seen_count(), 5);
    let output = out.finalize().unwrap();
    assert_eq!(output.pairs.len(), 1);
    assert!(output.pairs.contains(&(vs, ps)));
}

#[test]
fn oversized_unknown_file_rejects_before_collecting_any_shader() {
    let image = build_nup(&[NupBuildPackage {
        title_id: 1, version: 0, kind: NupPackageKind::Base, flags: 0,
        exefs: &[], romfs: &[
            ("a.bnsh", &shader_pair(123)),
            ("z_unknown.bin", &vec![0x55; SMALL_MAX_BLOB + 1]),
        ],
    }]);
    for workers in [1, 4] {
        let mut nup = NupReader::open(Cursor::new(image.as_slice())).unwrap();
        let pkg = nup.packages()[0].clone();
        let mut out = ShaderCollector::new(SplitConfig::default());
        let error = shader_split::scan_nup_subtree_with_workers(
            &mut nup, &pkg, NupSubtree::Romfs, None, &mut out, SMALL_MAX_BLOB, workers,
        ).unwrap_err();
        assert!(error.to_string().contains("z_unknown.bin"), "{error}");
        assert_eq!(out.seen_count(), 0);
    }
}

#[test]
fn large_linkdata_job_keeps_chunk_order_and_validates_checksums() {
    let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[123]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 445);
    let shader = build_glslc_single(&ctl, &code);
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&[0x55; 65536], 1);
    let count = 256;
    let total = 65536 * count + shader.len();
    let mut data = Vec::new();
    for word in [65536, count + 1, total] {
        data.extend((word as u32).to_le_bytes());
    }
    for _ in 0..count {
        data.extend(((compressed.len() + 4) as u32).to_le_bytes());
    }
    data.extend((shader.len() as u32).to_le_bytes());
    for _ in 0..count {
        data.resize(data.len().next_multiple_of(128), 0);
        data.extend((compressed.len() as u32).to_le_bytes());
        data.extend(&compressed);
    }
    let checksum = data.len() - 1;
    data.resize(data.len().next_multiple_of(128), 0);
    data.extend(shader);
    let mut table = Vec::new();
    for word in [0, total, data.len(), 1] {
        table.extend((word as u64).to_le_bytes());
    }
    let serial = scan_linkdata(&table, &data, 1, total).unwrap();
    let parallel = scan_linkdata(&table, &data, 4, total).unwrap();
    assert!(serial.rows[0].source.ends_with("#GLSLC@0x1000000"), "{}", serial.rows[0].source);
    assert_eq!(serial.shaders.len(), 1);
    assert_eq!(parallel.rows, serial.rows);
    assert_eq!(parallel.shaders, serial.shaders);
    data[checksum] ^= 1;
    let error = scan_linkdata(&table, &data, 1, total).unwrap_err().to_string();
    assert!(error.contains("DATA1.bin#0") && error.contains("zlib"), "{error}");
    assert_eq!(scan_linkdata(&table, &data, 4, total).unwrap_err().to_string(), error);
}

#[test]
fn linkdata_handles_buffered_gaps_backwards_offsets_and_loose_chunks() {
    let mut table = Vec::new();
    let mut data = vec![0; 300_000];
    for (i, offset) in [128, 4096, 290_000, 12_288].into_iter().enumerate() {
        let code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[100 + i as u32]);
        let ctl = build_nvn_ctl(code.len() as u32, None, 0, 445 + i as u32);
        let shader = build_glslc_single(&ctl, &code);
        data[offset..offset + shader.len()].copy_from_slice(&shader);
        for word in [offset, shader.len(), shader.len(), 0] {
            table.extend((word as u64).to_le_bytes());
        }
    }
    let serial = scan_linkdata(&table, &data, 1, 65536).unwrap();
    assert_eq!(serial.shaders.len(), 4);
    let parallel = scan_linkdata(&table, &data, 4, 65536).unwrap();
    assert_eq!(parallel.rows, serial.rows);
    assert_eq!(parallel.shaders, serial.shaders);

    let files = [("a.gz".to_owned(), kt_chunks(&[0x55; 65536], &shader_pair(10))),
                 ("b.gz".to_owned(), kt_chunks(&[0x55; 65536], &shader_pair(20)))];
    let serial = scan_batch(&files, 1).unwrap();
    let parallel = scan_batch(&files, 4).unwrap();
    assert_eq!(parallel.rows, serial.rows);
    assert_eq!(parallel.shaders, serial.shaders);
}

#[test]
fn iostore_oversized_ucas_streams_bounded_chunks_and_refuses_encrypted() {
    use archives::uepak::{IOSTORE_CHUNK_SHADER_CODE, IOSTORE_CHUNK_SHADER_LIBRARY, IOSTORE_TOC_MAGIC};

    let make_id = |n: u64, kind: u8| -> [u8; 12] {
        let mut id = [0u8; 12];
        id[..8].copy_from_slice(&n.to_le_bytes());
        id[11] = kind;
        id
    };
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[0x7100_0001]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, 701);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 1, &[0x7100_0002]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, 702);
    let rec_vs = build_lslg_record(b"SV", &vs_ctl, &vs_code);
    let rec_ps = build_lslg_record(b"SP", &ps_ctl, &ps_code);
    let group_data = [rec_vs.as_slice(), rec_ps.as_slice()].concat();
    let pad = vec![0xCCu8; SMALL_MAX_BLOB + 4096];

    let lib_id = make_id(1, IOSTORE_CHUNK_SHADER_LIBRARY);
    let grp_id = make_id(2, IOSTORE_CHUNK_SHADER_CODE);
    let mut lib = Vec::new();
    lib.extend_from_slice(&1u32.to_le_bytes()); // version
    lib.extend_from_slice(&1u32.to_le_bytes()); // 1 map hash
    lib.extend_from_slice(&[0u8; 20]);
    lib.extend_from_slice(&2u32.to_le_bytes()); // 2 shader hashes
    lib.extend_from_slice(&[0u8; 40]);
    lib.extend_from_slice(&1u32.to_le_bytes()); // 1 group ID
    lib.extend_from_slice(&grp_id);
    lib.extend_from_slice(&1u32.to_le_bytes()); // 1 map entry
    lib.extend_from_slice(&0u32.to_le_bytes());
    lib.extend_from_slice(&2u32.to_le_bytes());
    lib.extend_from_slice(&2u32.to_le_bytes()); // 2 shader entries (VS=0, PS=3)
    lib.extend_from_slice(&0u64.to_le_bytes());
    lib.extend_from_slice(&(3u64 | ((rec_vs.len() as u64) << 34)).to_le_bytes());
    lib.extend_from_slice(&1u32.to_le_bytes()); // 1 group entry
    lib.extend_from_slice(&0u32.to_le_bytes());
    lib.extend_from_slice(&2u32.to_le_bytes());
    lib.extend_from_slice(&(group_data.len() as u32).to_le_bytes());
    lib.extend_from_slice(&(group_data.len() as u32).to_le_bytes());
    lib.extend_from_slice(&2u32.to_le_bytes()); // 2 indices
    lib.extend_from_slice(&0u32.to_le_bytes());
    lib.extend_from_slice(&1u32.to_le_bytes());

    let build_toc = |encrypted: bool| -> (Vec<u8>, Vec<u8>) {
        let bs = 4096u32;
        let pad_blocks = pad.len() / bs as usize;
        let mut ucas = pad.clone();
        let lib_off = ucas.len() as u64;
        ucas.extend_from_slice(&lib);
        let lib_blk_pad = (bs as usize - (lib.len() % bs as usize)) % bs as usize;
        ucas.extend(std::iter::repeat_n(0u8, lib_blk_pad));
        let grp_off = ucas.len() as u64;
        ucas.extend_from_slice(&group_data);
        let grp_blk_pad = (bs as usize - (group_data.len() % bs as usize)) % bs as usize;
        ucas.extend(std::iter::repeat_n(0u8, grp_blk_pad));
        let lib_blocks = (lib.len() + lib_blk_pad) / bs as usize;
        let grp_blocks = (group_data.len() + grp_blk_pad) / bs as usize;
        let total_blocks = pad_blocks + lib_blocks + grp_blocks;

        let mut toc = vec![0u8; 144];
        toc[..16].copy_from_slice(&IOSTORE_TOC_MAGIC);
        toc[16] = 8;
        let put = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        put(&mut toc, 20, 144);
        put(&mut toc, 24, 2); // entry_count
        put(&mut toc, 28, total_blocks as u32);
        put(&mut toc, 32, 12);
        put(&mut toc, 36, 0);
        put(&mut toc, 40, 32);
        put(&mut toc, 44, bs);
        put(&mut toc, 52, 1);
        if encrypted {
            toc[80] = 2;
        }
        toc.extend_from_slice(&lib_id);
        toc.extend_from_slice(&grp_id);
        toc.extend_from_slice(&lib_off.to_be_bytes()[3..]);
        toc.extend_from_slice(&(lib.len() as u64).to_be_bytes()[3..]);
        toc.extend_from_slice(&grp_off.to_be_bytes()[3..]);
        toc.extend_from_slice(&(group_data.len() as u64).to_be_bytes()[3..]);
        for bi in 0..total_blocks {
            let at = (bi as u64) * (bs as u64);
            let mut row = [0u8; 12];
            row[..5].copy_from_slice(&at.to_le_bytes()[..5]);
            row[5..8].copy_from_slice(&bs.to_le_bytes()[..3]);
            row[8..11].copy_from_slice(&bs.to_le_bytes()[..3]);
            toc.extend_from_slice(&row);
        }
        assert!(ucas.len() > SMALL_MAX_BLOB);
        (toc, ucas)
    };

    let (toc, ucas) = build_toc(false);
    let image = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Game/Game.utoc", &toc), ("Game/Game.ucas", &ucas)],
    }]);
    let mut nup = NupReader::open(Cursor::new(image)).unwrap();
    let pkg = nup.packages()[0].clone();
    let mut out = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(&mut nup, &pkg, NupSubtree::Romfs, &mut out, SMALL_MAX_BLOB).unwrap();
    assert_eq!(out.unique_count(), 2);

    let (etoc, eucas) = build_toc(true);
    let enc_image = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Game/Game.utoc", &etoc), ("Game/Game.ucas", &eucas)],
    }]);
    let mut enup = NupReader::open(Cursor::new(enc_image)).unwrap();
    let epkg = enup.packages()[0].clone();
    let mut eout = ShaderCollector::new(SplitConfig::default());
    let err = scan_nup_subtree(&mut enup, &epkg, NupSubtree::Romfs, &mut eout, SMALL_MAX_BLOB)
        .unwrap_err()
        .to_string();
    assert!(err.contains("encrypted IoStore"), "{err}");

    // Encrypted .utoc with no shader library or export bundle chunks still fails closed.
    let mut bare_toc = vec![0u8; 144];
    bare_toc[..16].copy_from_slice(&IOSTORE_TOC_MAGIC);
    bare_toc[16] = 8;
    bare_toc[20..24].copy_from_slice(&144u32.to_le_bytes());
    bare_toc[32..36].copy_from_slice(&12u32.to_le_bytes());
    bare_toc[44..48].copy_from_slice(&4096u32.to_le_bytes());
    bare_toc[52..56].copy_from_slice(&1u32.to_le_bytes());
    bare_toc[80] = 2;
    let bare_image = build_nup(&[NupBuildPackage {
        title_id: 1,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[],
        romfs: &[("Bare/Bare.utoc", &bare_toc), ("Bare/Bare.ucas", &[])],
    }]);
    let mut bnup = NupReader::open(Cursor::new(bare_image)).unwrap();
    let bpkg = bnup.packages()[0].clone();
    let mut bout = ShaderCollector::new(SplitConfig::default());
    let berr = scan_nup_subtree(&mut bnup, &bpkg, NupSubtree::Romfs, &mut bout, SMALL_MAX_BLOB)
        .unwrap_err()
        .to_string();
    assert!(berr.contains("encrypted IoStore"), "{berr}");
}
