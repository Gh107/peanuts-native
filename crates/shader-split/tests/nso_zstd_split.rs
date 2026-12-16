// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Integration tests for Zstd-compressed SARC/BNSH, LZ4-compressed NSO0 exefs/main,
// NUP Exefs/Romfs label parity, and dump-root directory layout parity.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use archives::lz4_block::compress_lz4_block;
use archives::nso::NSO_MAGIC;
use archives::nup::{build_nup, NupBuildPackage, NupPackageKind, NupReader, NupSubtree};
use archives::sarc::build_sarc;
use archives::zstd_dec::ZSTD_MAGIC;
use shader_split::synth::{build_bnsh, build_nvn_ctl, build_nvn_gfx_code};
use shader_split::{
    format_shader_map, parse_shader_map, scan_directory, scan_file_path, scan_nup_subtree,
    ShaderCollector, ShaderStage, SplitConfig, DEFAULT_MAX_BLOB_BYTES,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn encode_zstd_raw_frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 16);
    out.extend_from_slice(&ZSTD_MAGIC);
    out.push(0x00);
    out.push(0x40);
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

fn build_lz4_nso(text: &[u8], ro: &[u8], data: &[u8]) -> Vec<u8> {
    let flags: u32 = 0b111 | (0b111 << 3);
    let plains = [text, ro, data];
    let stored: Vec<Vec<u8>> = plains.iter().map(|p| compress_lz4_block(p)).collect();

    let text_mo = 0usize;
    let ro_mo = (text.len() + 0xfff) & !0xfff;
    let data_mo = ro_mo + ((ro.len() + 0xfff) & !0xfff);
    let mem_offs = [text_mo, ro_mo, data_mo];

    let mut hdr = vec![0u8; 0x100];
    hdr[0..4].copy_from_slice(&NSO_MAGIC);
    hdr[0x0c..0x10].copy_from_slice(&flags.to_le_bytes());

    let mut cur_fo = 0x100usize;
    let mut body = Vec::new();
    for i in 0..3 {
        let base = 0x10 + i * 0x10;
        hdr[base..base + 4].copy_from_slice(&(cur_fo as u32).to_le_bytes());
        hdr[base + 4..base + 8].copy_from_slice(&(mem_offs[i] as u32).to_le_bytes());
        hdr[base + 8..base + 12].copy_from_slice(&(plains[i].len() as u32).to_le_bytes());
        hdr[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&(stored[i].len() as u32).to_le_bytes());
        hdr[0xa0 + i * 0x20..0xc0 + i * 0x20].copy_from_slice(&Sha256::digest(plains[i]));
        body.extend_from_slice(&stored[i]);
        cur_fo += stored[i].len();
    }
    hdr.extend_from_slice(&body);
    hdr
}

fn synth_bnsh_pair(seed: u32) -> Vec<u8> {
    let vs_code = build_nvn_gfx_code(ShaderStage::Vs, 0, &[seed, seed + 1]);
    let vs_ctl = build_nvn_ctl(vs_code.len() as u32, None, 0, seed + 10);
    let ps_code = build_nvn_gfx_code(ShaderStage::Ps, 0x0000_0001, &[seed + 2, seed + 3]);
    let ps_ctl = build_nvn_ctl(ps_code.len() as u32, None, 0, seed + 20);
    build_bnsh(&[&[
        (ShaderStage::Vs, &vs_ctl, &vs_code),
        (ShaderStage::Ps, &ps_ctl, &ps_code),
    ]])
}

#[test]
fn zstd_compressed_sarc_with_bnsh_extracts_shaders() {
    let bnsh = synth_bnsh_pair(0x1000);
    let sarc = build_sarc(&[("Shader/Stage.bnsh", &bnsh)]);
    let sarc_zs = encode_zstd_raw_frame(&sarc);

    let tmp = TempDirGuard::new("zstd_sarc_bnsh");
    let zs_path = tmp.path().join("Wonder.sarc.zs");
    fs::write(&zs_path, &sarc_zs).unwrap();

    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_file_path(
        &zs_path,
        "Shader/Wonder.sarc.zs",
        &mut collector,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();
    let split_out = collector.finalize().unwrap();
    assert_eq!(split_out.rows.len(), 2);
    assert!(split_out
        .rows
        .iter()
        .all(|r| r.source == "/Shader/Wonder.sarc.zs/Shader/Stage.bnsh#BNSH@0x0#var0"));
    assert!(split_out.rows.iter().any(|r| r.package == "vs_other.bin"));
    assert!(split_out.rows.iter().any(|r| r.package == "ps_other.bin"));
}

#[test]
fn lz4_nso_exefs_main_with_bnsh_extracts_main_package() {
    let bnsh = synth_bnsh_pair(0x2000);
    let mut ro = vec![0u8; 0x100];
    ro.extend_from_slice(&bnsh);
    let main_nso = build_lz4_nso(&[0x90u8; 0x400], &ro, &[0x55u8; 0x80]);

    let nup_img = build_nup(&[NupBuildPackage {
        title_id: 0x0100_0000_0001_0000,
        version: 0,
        kind: NupPackageKind::Base,
        flags: 0,
        exefs: &[("main", &main_nso)],
        romfs: &[],
    }]);

    let mut nup = NupReader::open(Cursor::new(&nup_img)).unwrap();
    let pkg = nup.select_package("base").unwrap().clone();
    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_nup_subtree(
        &mut nup,
        &pkg,
        NupSubtree::Exefs,
        &mut collector,
        DEFAULT_MAX_BLOB_BYTES,
    )
    .unwrap();

    let split_out = collector.finalize().unwrap();
    assert_eq!(split_out.rows.len(), 2);
    assert!(split_out
        .rows
        .iter()
        .all(|r| r.source.starts_with("main#BNSH@")));
    assert!(split_out.rows.iter().any(|r| r.package == "vs_main.bin"));
    assert!(split_out.rows.iter().any(|r| r.package == "ps_main.bin"));
}

#[test]
fn dump_root_directory_labels_exefs_main_and_romfs_zstd_sarc() {
    let main_bnsh = synth_bnsh_pair(0x3000);
    let mut ro = vec![0u8; 0x80];
    ro.extend_from_slice(&main_bnsh);
    let main_nso = build_lz4_nso(&[0xAAu8; 0x200], &ro, &[0xBBu8; 0x40]);

    let romfs_bnsh = synth_bnsh_pair(0x4000);
    let romfs_sarc = build_sarc(&[("Shader/Foo.bnsh", &romfs_bnsh)]);
    let romfs_zs = encode_zstd_raw_frame(&romfs_sarc);

    let tmp = TempDirGuard::new("dump_root_split");
    let exefs_dir = tmp.path().join("exefs");
    let romfs_shader_dir = tmp.path().join("romfs").join("Shader");
    fs::create_dir_all(&exefs_dir).unwrap();
    fs::create_dir_all(&romfs_shader_dir).unwrap();
    fs::write(exefs_dir.join("main"), &main_nso).unwrap();
    fs::write(romfs_shader_dir.join("foo.sarc.zs"), &romfs_zs).unwrap();

    let mut collector = ShaderCollector::new(SplitConfig::default());
    scan_directory(tmp.path(), &mut collector, DEFAULT_MAX_BLOB_BYTES).unwrap();
    let split_out = collector.finalize().unwrap();
    let tsv = format_shader_map(&split_out);
    let rows = parse_shader_map(&tsv).unwrap();

    assert_eq!(rows.len(), 4);
    assert!(rows
        .iter()
        .any(|r| r.package == "vs_main.bin" && r.source.starts_with("main#BNSH@")));
    assert!(rows
        .iter()
        .any(|r| r.package == "ps_main.bin" && r.source.starts_with("main#BNSH@")));
    assert!(rows.iter().any(|r| {
        r.package == "vs_other.bin" && r.source == "/Shader/foo.sarc.zs/Shader/Foo.bnsh#BNSH@0x0#var0"
    }));
    assert!(rows.iter().any(|r| {
        r.package == "ps_other.bin" && r.source == "/Shader/foo.sarc.zs/Shader/Foo.bnsh#BNSH@0x0#var0"
    }));
    assert!(!rows.iter().any(|r| r.source.contains("/romfs/") || r.source.contains("/exefs/")));

    // Verify flat RomFS directories (without exefs/ + romfs/) remain unchanged.
    let flat = TempDirGuard::new("flat_romfs_split");
    let flat_shader = flat.path().join("Shader");
    fs::create_dir_all(&flat_shader).unwrap();
    fs::write(flat_shader.join("foo.sarc.zs"), &romfs_zs).unwrap();

    let mut flat_collector = ShaderCollector::new(SplitConfig::default());
    scan_directory(flat.path(), &mut flat_collector, DEFAULT_MAX_BLOB_BYTES).unwrap();
    let flat_out = flat_collector.finalize().unwrap();
    assert_eq!(flat_out.rows.len(), 2);
    assert!(flat_out
        .rows
        .iter()
        .all(|r| r.source == "/Shader/foo.sarc.zs/Shader/Foo.bnsh#BNSH@0x0#var0"));
}
