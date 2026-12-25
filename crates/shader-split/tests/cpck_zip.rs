// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
use shader_split::{
    ShaderCollector, ShaderStage, scan_blob, scan_reader,
    synth::{build_nvn_ctl, build_nvn_gfx_code},
};
use std::io::Cursor;

fn put(b: &mut [u8], at: usize, value: usize) {
    b[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
}

fn cache(stage: ShaderStage) -> Vec<u8> {
    let code = build_nvn_gfx_code(stage, 0, &[42; 16]);
    let ctl = build_nvn_ctl(code.len() as u32, None, 0, 1);
    let mut record = vec![0; 0x65];
    record[1] = u8::from(stage == ShaderStage::Ps);
    let desc = &mut record[5..];
    put(desc, 0x10, 0x60 + code.len() + ctl.len());
    put(desc, 0x54, code.len());
    put(desc, 0x58, ctl.len());
    put(desc, 0x5c, 0x60 + code.len());
    record.extend(code);
    record.extend(ctl);
    let mut b = b"CPCK".to_vec();
    b.resize(20, 0);
    put(&mut b, 4, 10);
    put(&mut b, 8, 2);
    put(&mut b, 16, record.len());
    for chunk in record.chunks(8) {
        b.push(255);
        b.extend(chunk);
    }
    let dir = b.len();
    put(&mut b, 12, dir);
    b.resize(dir + 24, 0);
    for i in [dir, dir + 12] {
        put(&mut b, i + 4, 0x8c000000 | (dir - 16));
        put(&mut b, i + 8, 16);
    }
    b
}

// The two names deliberately differ only in their separators.
fn zip(files: &[(&str, &[u8])], deflate: bool) -> Vec<u8> {
    let mut b = Vec::new();
    let mut directory = Vec::new();
    for &(name, data) in files {
        let bytes = if deflate {
            miniz_oxide::deflate::compress_to_vec(data, 1)
        } else {
            data.to_vec()
        };
        let mut h = [0; 30];
        h[..4].copy_from_slice(b"PK\x03\x04");
        h[4] = 20;
        h[8] = if deflate { 8 } else { 0 };
        put(&mut h, 14, crc32fast::hash(data) as usize);
        put(&mut h, 18, bytes.len());
        put(&mut h, 22, data.len());
        h[26] = name.len() as u8;
        let mut row = [0; 46];
        row[..4].copy_from_slice(b"PK\x01\x02");
        row[6..32].copy_from_slice(&h[4..]);
        put(&mut row, 42, b.len());
        directory.extend(row);
        directory.extend(name.as_bytes());
        b.extend(h);
        b.extend(name.replace('/', "\\").as_bytes());
        b.extend(bytes);
    }
    let mut end = [0; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8] = files.len() as u8;
    end[10] = end[8];
    put(&mut end, 12, directory.len());
    put(&mut end, 16, b.len());
    b.extend(directory);
    b.extend(end);
    b
}

#[test]
fn loose_alias_sarc_and_zip_agree() {
    let data = cache(ShaderStage::Vs);
    let mut out = ShaderCollector::new(Default::default());
    scan_blob(&data, "a.FXCB", &mut out).unwrap();
    assert_eq!(out.seen_count(), 1);
    let sarc = archives::sarc::build_sarc(&[("a.fxcb", &data)]);
    scan_blob(&sarc, "a.sarc", &mut out).unwrap();
    for deflate in [false, true] {
        let b = zip(&[("dir/a.fxcb", &data)], deflate);
        scan_reader(
            Cursor::new(&b),
            b.len() as u64,
            "a.pak",
            "a.pak",
            &mut out,
            8192,
        )
        .unwrap();
        scan_blob(&b, "a.zip", &mut out).unwrap();
    }
    assert_eq!(out.seen_count(), 6);
    assert_eq!(out.unique_count(), 1);
}

#[test]
fn malformed_cache_and_zip_bounds() {
    let data = cache(ShaderStage::Ps);
    let mut out = ShaderCollector::new(Default::default());
    for i in [
        4,
        8,
        12,
        16,
        21 + 1,
        21 + 5 + 0x10 + 2,
        data.len() - 8,
        data.len() - 4,
    ] {
        let mut b = data.clone();
        b[i] ^= 1;
        assert!(scan_blob(&b, "a.fxcb", &mut out).is_err(), "{i}");
    }
    let mut b = zip(&[("dir/a.fxcb", &data)], false);
    assert!(scan_reader(Cursor::new(&b), b.len() as u64, "a", "a", &mut out, 128).is_err());
    for i in [4, 23, b.len() - 1] {
        assert!(scan_blob(&b[..i], "a.zip", &mut out).is_err());
    }
    b[18] ^= 1;
    assert!(scan_blob(&b, "a.zip", &mut out).is_err());
    b[18] ^= 1;
    b[30] = b'X';
    assert!(scan_blob(&b, "a.zip", &mut out).is_err());
    assert_eq!(out.seen_count(), 0);
}

#[test]
fn damaged_member_does_not_hide_neighbors() {
    let a = cache(ShaderStage::Vs);
    let b = cache(ShaderStage::Ps);
    let mut bytes = zip(
        &[
            ("a.fxcb", &a),
            ("bad", b"broken"),
            ("bad.fxcb", b"CPCK"),
            ("b.fxcb", &b),
        ],
        false,
    );
    let i = bytes.windows(6).position(|s| s == b"broken").unwrap();
    bytes[i] ^= 1;
    let mut out = ShaderCollector::new(Default::default());
    let dir = std::env::temp_dir().join(format!("shader-zip-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.pak"), &bytes).unwrap();
    let result = shader_split::scan_directory(&dir, &mut out, 8192);
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
    assert_eq!(out.unique_count(), 2);
}

#[test]
fn repeated_member_range_is_rejected() {
    let mut b = zip(&[("a", b"hello"), ("a", b"hello")], false);
    let second = b.len() - 22 - 47;
    put(&mut b, second + 42, 0);
    let mut out = ShaderCollector::new(Default::default());
    assert!(scan_blob(&b, "a.zip", &mut out).is_err());
}

#[test]
fn members_that_deflate_well_keep_their_neighbors() {
    // An empty height map deflates about 1000 times, far over 16 times a small archive.
    let shader = cache(ShaderStage::Vs);
    let map = vec![0; 1 << 20];
    let b = zip(&[("map", &map), ("a.fxcb", &shader)], true);
    assert!(b.len() * 16 < map.len());
    let scan = |limit| {
        let mut out = ShaderCollector::new(Default::default());
        scan_reader(
            Cursor::new(&b),
            b.len() as u64,
            "a.pak",
            "a.pak",
            &mut out,
            limit,
        )
        .map(|()| out.unique_count())
    };
    assert_eq!(scan(2 << 20).unwrap(), 1);
    // The members together still have to fit in the limit.
    assert!(scan(1 << 20).is_err());
}
