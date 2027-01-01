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
    let [cat, man, idx, checks] = [24, 72, 88, 104].map(|i| format::u64_at(b, i) as usize);
    let catalog = Sha256::digest(&b[cat..man]);
    let manifest = Sha256::digest(&b[man..idx]);
    let index = Sha256::new()
        .chain_update(&b[idx..idx + 24 * format::u64_at(b, 96) as usize])
        .chain_update(&b[checks..format::u64_at(b, 16) as usize])
        .finalize();
    b[120..152].copy_from_slice(&catalog);
    b[152..184].copy_from_slice(&manifest);
    b[184..216].copy_from_slice(&index);
    word(b, 252, crc32c(&b[..252]));
    b.copy_within(..256, 4096);
}

fn fixture() -> Vec<u8> {
    fixture_data(b"test")
}

fn fixture_data(data: &[u8]) -> Vec<u8> {
    fixture_platform(data, 1)
}

fn fixture_platform(data: &[u8], platform: u8) -> Vec<u8> {
    let cat = DATA + data.len().next_multiple_of(16);
    let man = cat + 560;
    let idx = man + 256;
    let checks = idx + 32;
    let check_size = data.len().div_ceil(format::SLICE) * 4;
    let mut b = vec![0; checks + check_size];
    b[..4].copy_from_slice(b"NXAR");
    for (at, v) in [(4, 0x30000), (8, 256), (12, 1), (224, 16384)] {
        word(&mut b, at, v);
    }
    for (at, v) in [
        (16, b.len()),
        (24, cat),
        (32, 560),
        (56, DATA),
        (64, data.len()),
        (72, man),
        (80, 256),
        (88, idx),
        (96, 1),
        (104, checks),
        (112, check_size),
    ] {
        long(&mut b, at, v as u64);
    }
    b[DATA..DATA + data.len()].copy_from_slice(data);
    long(&mut b, idx, DATA as u64);
    word(&mut b, idx + 8, data.len() as u32);
    word(&mut b, idx + 12, data.len() as u32);
    for (i, part) in data.chunks(format::SLICE).enumerate() {
        word(&mut b, checks + 4 * i, crc32c(part));
    }
    let m = &mut b[man..idx];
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
        (128, data.len() as u32),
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
    hash.update(b"NX-SNAPSHOT-ID\0\x03\0");
    hash.update([platform]);
    hash.update(APP.to_le_bytes());
    hash.update(APP.to_le_bytes());
    hash.update([0; 21]);
    hash.update(3u32.to_le_bytes());
    hash.update(b"\x01\0\0\0\0\x01\x05\0\0\0romfs\x02\x07\0\0\0romfs/a");
    hash.update((data.len() as u64).to_le_bytes());
    hash.update(digest);
    let c = &mut b[cat..man];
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
        (136, u32::from(platform)),
        (196, u32::MAX),
        (288, data.len() as u32),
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
fn extracted_tree_identity_includes_platform() {
    let path = std::env::temp_dir().join(format!("nx-platform-{}.nx", std::process::id()));
    let mount = |data: &[u8]| {
        fs::write(&path, data).unwrap();
        ffi::open_file(File::open(&path).unwrap())
    };
    let mut tree = fixture_platform(b"test", 2);
    assert!(mount(&tree).is_ok());
    tree[CAT + 136] = 1;
    seal(&mut tree);
    assert!(mount(&tree).err().unwrap().to_string().contains("identity"));
    assert!(mount(&fixture_platform(b"test", 0)).is_err());
    let mut native = fixture_platform(b"test", 2);
    native[CAT + 272 + 32] = 1;
    // The fixture's optional native hash records are tied to a different
    // content ID. Omit the extension to isolate platform validation.
    word(&mut native, CAT + 40, 0);
    seal(&mut native);
    assert!(
        mount(&native)
            .err()
            .unwrap()
            .to_string()
            .contains("native Switch 2")
    );
    fs::remove_file(path).unwrap();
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

#[cfg(feature = "compact")]
#[test]
fn compact_shares_equal_blocks_without_changing_snapshot() {
    const CHUNK: usize = 65536;
    let mut b = fixture_data(&vec![42; 2 * CHUNK]);
    let m = format::u64_at(&b, 72) as usize;
    let i = format::u64_at(&b, 88) as usize;
    // Split the fixture's single extent into two physical blocks.
    b.splice(i + 32..i + 32, [0; 16]);
    let len = b.len();
    long(&mut b, 16, len as u64);
    long(&mut b, 96, 2);
    long(&mut b, 104, (i + 48) as u64);
    b.copy_within(m + 244..m + 250, m + 248);
    for (at, value) in [
        (28, 2),
        (64, 248),
        (140, 2),
        (192, 248),
        (216, 253),
        (244, 1),
    ] {
        word(&mut b, m + at, value);
    }
    for id in 0..2 {
        let at = i + 24 * id;
        long(&mut b, at, (DATA + id * CHUNK) as u64);
        word(&mut b, at + 8, CHUNK as u32);
        word(&mut b, at + 12, CHUNK as u32);
        word(&mut b, at + 20, (id * 4) as u32);
    }
    seal(&mut b);
    let dir = std::env::temp_dir().join(format!("nx-share-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let input = dir.join("in.nx");
    let output = dir.join("out.nx");
    fs::write(&input, &b).unwrap();
    let mut calls = 0;
    let out = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&output)
        .unwrap();
    format::compact::compact(File::open(&input).unwrap(), out, |_, _| {
        calls += 1;
        Ok(0)
    })
    .unwrap();
    let smaller = fs::read(&output).unwrap();
    assert_eq!(calls, 1);
    assert_eq!(format::u64_at(&smaller, 96), 1);
    assert_eq!(format::u64_at(&smaller, 112), 16);
    assert_eq!(&smaller[120..152], &b[120..152]);
    let m = format::u64_at(&smaller, 72) as usize;
    assert_eq!(&smaller[m + 240..m + 248], &[0; 8]);
    assert!(smaller.len() + CHUNK <= b.len());
    // Dense compaction instead supplies the complete contiguous run to
    // the encoder, including both halves and all eight CRC slices.
    let out = File::options()
        .read(true)
        .write(true)
        .truncate(true)
        .open(&output)
        .unwrap();
    format::compact::rewrite(File::open(&input).unwrap(), out, true, |bytes, _| {
        assert_eq!(bytes.len(), 2 * CHUNK);
        Ok(0)
    })
    .unwrap();
    let grouped = fs::read(&output).unwrap();
    assert_eq!(format::u64_at(&grouped, 96), 1);
    assert_eq!(format::u64_at(&grouped, 112), 32);
    // A shared reference in the deduplicated result must stay shared.
    fs::write(&input, &smaller).unwrap();
    let out = File::options()
        .read(true)
        .write(true)
        .truncate(true)
        .open(&output)
        .unwrap();
    format::compact::rewrite(File::open(&input).unwrap(), out, true, |bytes, _| {
        assert_eq!(bytes.len(), CHUNK);
        Ok(0)
    })
    .unwrap();
    assert_eq!(fs::read(&output).unwrap(), smaller);
    fs::remove_file(input).unwrap();
    fs::remove_file(output).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[cfg(feature = "compact")]
#[test]
fn compact_checks_blocks_encoder_and_file_digests() {
    use format::compact::compact;
    let dir = std::env::temp_dir().join(format!("nx-compact-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let input = dir.join("input.nx");
    let output = dir.join("output.nx");
    let run_mode = |b: &[u8], value, dense| {
        fs::write(&input, b).unwrap();
        let out = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&output)
            .unwrap();
        let result =
            format::compact::rewrite(File::open(&input).unwrap(), out, dense, |_, frame| {
                let encoded = [40, 181, 47, 253, 96, 0, 255, 3, 0, 8, value];
                frame[..encoded.len()].copy_from_slice(&encoded);
                Ok(encoded.len())
            });
        let bytes = fs::read(&output).unwrap();
        fs::remove_file(&output).unwrap();
        result.map(|_| bytes)
    };
    let run = |b: &[u8], value| run_mode(b, value, false);
    let mut src = fixture_data(&[7; 65536]);
    long(&mut src, 216, 42);
    seal(&mut src);
    src.extend([0; 32]);
    let smaller = run(&src, 7).unwrap();
    // With one block, dense mode must preserve the name pool at offset 244.
    assert_eq!(run_mode(&src, 7, true).unwrap(), smaller);
    assert!(smaller.len() < src.len() - 65536 + 32);
    assert_eq!(format::u64_at(&smaller, 216), 0);
    assert_eq!(&smaller[..256], &smaller[4096..4096 + 256]);
    assert_eq!(&smaller[120..184], &src[120..184]);
    assert_eq!(run(&smaller, 7).unwrap(), smaller);
    assert!(
        run(&src, 8)
            .unwrap_err()
            .to_string()
            .contains("changed a block")
    );
    src[DATA] ^= 1;
    assert!(run(&src, 7).unwrap_err().to_string().contains("CRC-32C"));
    let checks = format::u64_at(&src, 104) as usize;
    let crc = crc32c(&src[DATA..DATA + format::SLICE]);
    word(&mut src, checks, crc);
    seal(&mut src);
    // With matching CRCs, retaining the altered raw bytes must still fail SHA.
    fs::write(&input, &src).unwrap();
    let out = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&output)
        .unwrap();
    let err = compact(File::open(&input).unwrap(), out, |_, _| Ok(0)).unwrap_err();
    assert!(err.to_string().contains("digest mismatch"), "{err}");
    fs::remove_file(input).unwrap();
    fs::remove_file(output).unwrap();
    fs::remove_dir(dir).unwrap();
}
