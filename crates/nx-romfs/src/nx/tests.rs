//! A single synthetic romfs/a file. Fixed record positions let the tests
//! damage one layer at a time without depending on an archive writer.
use super::*;
use archives::nup::{NupReader, NupSubtree};
use checksum::crc32c;
use sha2::{Digest, Sha256};
use std::fs;

const APP: u64 = 0x0100_face_00b0_b000;
const DATA: usize = 8192;
const CAT: usize = DATA + 16;
const MAN: usize = CAT + 560;
const INDEX: usize = MAN + 256;
const CHECKS: usize = INDEX + 32;

fn word(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
}
fn long(b: &mut [u8], i: usize, v: u64) {
    b[i..i + 8].copy_from_slice(&v.to_le_bytes());
}
fn seal(b: &mut [u8]) {
    let catalog = Sha256::digest(&b[CAT..MAN]);
    let manifest = Sha256::digest(&b[MAN..INDEX]);
    let index = Sha256::new()
        .chain_update(&b[INDEX..INDEX + 24])
        .chain_update(&b[CHECKS..])
        .finalize();
    b[120..152].copy_from_slice(&catalog);
    b[152..184].copy_from_slice(&manifest);
    b[184..216].copy_from_slice(&index);
    word(b, 252, crc32c(&b[..252]));
    b.copy_within(..256, 4096);
}

fn fixture() -> Vec<u8> {
    let mut b = vec![0; CHECKS + 4];
    b[..4].copy_from_slice(b"NXAR");
    for (at, v) in [(4, 0x30000), (8, 256), (12, 1), (224, 16384)] {
        word(&mut b, at, v);
    }
    for (at, v) in [
        (16, b.len()),
        (24, CAT),
        (32, 560),
        (56, DATA),
        (64, 4),
        (72, MAN),
        (80, 256),
        (88, INDEX),
        (96, 1),
        (104, CHECKS),
        (112, 4),
    ] {
        long(&mut b, at, v as u64);
    }
    let data = b"test";
    b[DATA..DATA + 4].copy_from_slice(data);
    long(&mut b, INDEX, DATA as u64);
    word(&mut b, INDEX + 8, 4);
    word(&mut b, INDEX + 12, 4);
    word(&mut b, CHECKS, crc32c(data));
    let m = &mut b[MAN..INDEX];
    m[..8].copy_from_slice(b"NXMF\x01\0\x60\0");
    for (at, v) in [
        (8, 256),
        (16, 2),
        (20, 1),
        (24, 2),
        (28, 1),
        (32, 96),
        (40, 128),
        (48, 192),
        (56, 240),
        (64, 244),
        (72, 6),
    ] {
        word(m, at, v);
    }
    // Root and romfs directory, one file and one raw block reference.
    for (at, v) in [
        (100, 1),
        (112, 1),
        (116, 1),
        (128, 4),
        (140, 1),
        (144, 16),
        (192, 244),
        (200, 5),
        (204, 1),
        (208, 1),
        (216, 249),
        (224, 1),
        (232, 2),
    ] {
        word(m, at, v);
    }
    m[244..250].copy_from_slice(b"romfsa");
    let digest = Sha256::digest(data);
    m[148..180].copy_from_slice(&digest);
    let mut hash = Sha256::new();
    hash.update(b"NX-SNAPSHOT-ID\0\x03\0\x01");
    hash.update(APP.to_le_bytes());
    hash.update(APP.to_le_bytes());
    hash.update([0; 21]);
    hash.update(3u32.to_le_bytes());
    hash.update(b"\x01\0\0\0\0\x01\x05\0\0\0romfs\x02\x07\0\0\0romfs/a");
    hash.update(4u64.to_le_bytes());
    hash.update(digest);
    let c = &mut b[CAT..MAN];
    c[..8].copy_from_slice(b"NXCT\x01\0\x80\0");
    for (at, v) in [
        (8, 560),
        (20, 1),
        (24, 1),
        (28, 1),
        (40, 1),
        (48, 128),
        (56, 208),
        (64, 272),
        (88, 392),
        (136, 1),
        (196, u32::MAX),
        (288, 4),
        (392, format::FILE_HASHES),
        (400, 1),
        (408, 424),
        (416, 136),
    ] {
        word(c, at, v);
    }
    long(c, 128, APP);
    long(c, 208, APP);
    c[328..360].copy_from_slice(&hash.finalize());
    c[424..432].copy_from_slice(b"PNFH\x01\0\x10\0");
    word(c, 444, 2);
    word(c, 472, 2);
    word(c, 512, 2);
    word(c, 520, 2);
    seal(&mut b);
    b
}

#[test]
fn reader_releases_views_and_rejects_damage() {
    let path = std::env::temp_dir().join(format!("nx-reader-{}.nx", std::process::id()));
    let good = fixture();
    let save = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        File::open(&path).unwrap()
    };
    let view = ffi::open_file(save(&good)).unwrap();
    let weak = Arc::downgrade(&view);
    let mut pkg = Package::open(&path).unwrap();
    drop(view);
    #[cfg(unix)]
    assert!(weak.upgrade().is_some());
    assert!(pkg.seek(SeekFrom::Current(-1)).is_err());
    let mut nup = NupReader::open(&mut pkg).unwrap();
    let base = nup.select_package("base").unwrap().clone();
    let mut out = Vec::new();
    nup.copy_file(&base, NupSubtree::Romfs, "a", &mut out)
        .unwrap();
    assert_eq!(out, b"test");
    drop(nup);
    drop(pkg);
    assert!(weak.upgrade().is_none());

    let mut bad = good.clone();
    bad[252] ^= 1;
    assert!(ffi::open_file(save(&bad)).is_ok());
    bad[4096 + 252] ^= 1;
    assert!(ffi::open_file(save(&bad)).is_err());
    for at in [CAT + 8, MAN + 8, INDEX + 8, CHECKS] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        assert!(ffi::open_file(save(&bad)).is_err());
    }
    for at in [CAT + 440, CAT + 448, CAT + 512] {
        let mut bad = good.clone();
        bad[at] ^= 3;
        seal(&mut bad);
        let err = ffi::open_file(save(&bad)).err().unwrap();
        assert!(err.to_string().contains("hash"), "{err}");
    }
    let mut bad = good;
    bad[DATA] ^= 1;
    let view = ffi::open_file(save(&bad)).unwrap();
    assert!(view.copy(view.files[0].0, &mut [0; 1]).is_err());
    drop(view);
    fs::remove_file(path).unwrap();
}
