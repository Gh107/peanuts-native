//! Synthetic block store. Separate physical IDs exercise cache turnover even
//! when the payload repeats. There are no archive writer dependencies.
use super::*;
use crate::nx::store::{Store, Stored};
use archives::nx::read_at::ReadAt;
use std::{fs, io::Write, sync::Arc, time::Instant};

const CHUNK: usize = 65536;
const COUNT: usize = 256;

fn sample(compressed: bool) -> (Stored, std::path::PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "nx-blocks-{}-{compressed}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let mut f = File::create_new(&path).unwrap();
    let mut blocks = Blocks {
        index: vec![],
        checks: vec![],
        refs: vec![],
    };
    let mut offset = 0u64;
    for id in 0..COUNT as u32 {
        let frame = [40, 181, 47, 253, 96, 0, 255, 3, 0, 8, id as u8];
        let raw = vec![id as u8; CHUNK];
        let bytes = if compressed { &frame[..] } else { &raw[..] };
        blocks.refs.extend(id.to_le_bytes());
        blocks.index.extend(offset.to_le_bytes());
        for n in [
            bytes.len() as u32,
            CHUNK as u32,
            compressed as u32,
            (blocks.checks.len() / 4) as u32,
        ] {
            blocks.index.extend(n.to_le_bytes());
        }
        for slice in raw.chunks(SLICE) {
            blocks.checks.extend(crc32c(slice).to_le_bytes());
        }
        f.write_all(bytes).unwrap();
        offset += bytes.len() as u64;
    }
    drop(f);
    let store = Arc::new(Store::new(File::open(&path).unwrap(), blocks).unwrap());
    let entry = Entry {
        path: String::new(),
        size: (CHUNK * COUNT) as u64,
        digest: [0; 32],
        chunk_size_bytes: CHUNK as u32,
        first: 0,
        count: COUNT,
    };
    (Stored::new(&store, entry).unwrap(), path)
}

#[test]
fn reads_across_slices_blocks_and_eviction() {
    for compressed in [false, true] {
        let (file, path) = sample(compressed);
        for i in (0..COUNT - 1).chain(0..2) {
            for (off, n) in [(17, 40), (SLICE - 4, 12), (CHUNK - 7, 11), (1, CHUNK + 13)] {
                let mut buf = vec![0; n];
                let at = i * CHUNK + off;
                file.read_at(at as u64, &mut buf).unwrap();
                assert!(
                    buf.iter()
                        .enumerate()
                        .all(|(j, &v)| v == ((at + j) / CHUNK) as u8)
                );
            }
        }
        drop(file);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn whole_block_streams_verify_every_block() {
    use std::io::{Seek, SeekFrom};
    for compressed in [false, true] {
        let (file, path) = sample(compressed);
        let mut buf = vec![0; 17 * CHUNK + 19];
        file.read_at(SLICE as u64, &mut buf).unwrap();
        assert!(
            buf.iter()
                .enumerate()
                .all(|(i, &v)| v == ((SLICE + i) / CHUNK) as u8)
        );
        // Damage a middle block after streaming it. Full blocks must still
        // be checked even when several raw blocks share one read.
        let mut writer = File::options().write(true).open(&path).unwrap();
        let bad = if compressed {
            6 * 11 + 10
        } else {
            6 * CHUNK + 31
        };
        writer.seek(SeekFrom::Start(bad as u64)).unwrap();
        writer.write_all(&[255]).unwrap();
        drop(writer);
        let err = file.read_at(SLICE as u64, &mut buf).unwrap_err();
        assert!(err.to_string().contains("block 6 failed CRC-32C"));
        drop(file);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn failed_verification_never_populates_the_cache() {
    use std::io::{Seek, SeekFrom};
    for compressed in [false, true] {
        let (file, path) = sample(compressed);
        let mut writer = File::options().write(true).open(&path).unwrap();
        // Change the first raw slice or the repeated value of the RLE frame.
        writer
            .seek(SeekFrom::Start(if compressed { 10 } else { 31 }))
            .unwrap();
        writer.write_all(&[5]).unwrap();
        drop(writer);
        for _ in 0..2 {
            let err = file.read_at(1, &mut [0; 4]).unwrap_err();
            assert!(err.to_string().contains("CRC-32C"));
        }
        if !compressed {
            file.read_at(SLICE as u64, &mut [0; 4]).unwrap();
            assert!(file.read_at(1, &mut [0; 4]).is_err());
        }
        drop(file);
        fs::remove_file(path).unwrap();
    }
}

#[test]
#[ignore = "release-mode I/O benchmark"]
fn read_bench() {
    for compressed in [false, true] {
        let (file, path) = sample(compressed);
        for (name, size, stride, span, count) in [
            ("small", 64, CHUNK + 32, CHUNK * 8, 16384),
            ("hot", 4096, CHUNK * 71, CHUNK * 128, 16384),
            ("stream", CHUNK, CHUNK, CHUNK * COUNT, 2048),
        ] {
            let mut buf = vec![0; size];
            let mut times = Vec::new();
            for _ in 0..5 {
                let start = Instant::now();
                for i in 0..count {
                    let off = i * stride % span;
                    file.read_at(off as u64, &mut buf).unwrap();
                    assert_eq!(buf[0], (off / CHUNK) as u8);
                    std::hint::black_box(&buf);
                }
                times.push(start.elapsed().as_micros());
            }
            times.sort_unstable();
            println!(
                "compressed={compressed} {name} {count} reads median {} us",
                times[2]
            );
        }
        drop(file);
        fs::remove_file(path).unwrap();
    }
}
