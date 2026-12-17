//! The archives crate's readers on made-up containers: bounded streaming reads, malformed and cyclic inputs refused, a tampered .nup found.

use std::io::{Cursor, Read, Seek, SeekFrom};

use archives::ArchiveError;
use archives::nup::{NupBuildPackage, NupCodec, NupPackageKind, NupReader, NupSubtree, build_nup};
use archives::pfs0::{Pfs0Reader, build_pfs0};
use archives::romfs::{ROMFS_NONE, RomFsReader, build_romfs};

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
    assert_eq!(
        bounded.read_to_vec_bounded(1024).unwrap(),
        b"NSO0_MAIN_PAYLOAD"
    );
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
    files.push((
        "Shader/alpha/test.bnsh".to_string(),
        b"BNSH_DATA_ALPHA".to_vec(),
    ));
    files.push(("Shader/beta/empty.bin".to_string(), Vec::new()));

    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_slice()))
        .collect();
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
        Err(ArchiveError::TruncatedHeader {
            format: "RomFS",
            ..
        })
    ));

    // Bad header_size
    let mut bad_hdr = img.clone();
    bad_hdr[0..8].copy_from_slice(&0x40u64.to_le_bytes());
    assert!(matches!(
        RomFsReader::open(Cursor::new(&bad_hdr)),
        Err(ArchiveError::CorruptData {
            format: "RomFS",
            ..
        })
    ));

    // Integer overflow in file_meta_table_offset + size
    let mut ovf = img.clone();
    ovf[0x38..0x40].copy_from_slice(&u64::MAX.to_le_bytes());
    ovf[0x40..0x48].copy_from_slice(&0x20u64.to_le_bytes());
    assert!(matches!(
        RomFsReader::open(Cursor::new(&ovf)),
        Err(ArchiveError::IntegerOverflow {
            format: "RomFS",
            ..
        })
    ));

    // Cyclic dir sibling pointer detected during walk/list
    let mut cyc = img.clone();
    let dir_meta_off = u64::from_le_bytes(cyc[0x18..0x20].try_into().unwrap()) as usize;
    // Root's first_child_dir is dir 1; point dir 1's next_sibling back to dir 1!
    let first_child =
        u32::from_le_bytes(cyc[dir_meta_off + 8..dir_meta_off + 12].try_into().unwrap());
    assert_ne!(first_child, ROMFS_NONE);
    let c_off = dir_meta_off + first_child as usize;
    cyc[c_off + 4..c_off + 8].copy_from_slice(&first_child.to_le_bytes());
    let mut r = RomFsReader::open(Cursor::new(&cyc)).unwrap();
    assert!(matches!(
        r.list_dir(""),
        Err(ArchiveError::CyclicStructure {
            format: "RomFS",
            ..
        })
    ));

    // Traversal with ".." rejected
    assert!(matches!(
        r.find_file("../secret"),
        Err(ArchiveError::InvalidName {
            format: "RomFS",
            ..
        })
    ));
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

    let addon_pkg = nup
        .select_package("addon/010015100b515001")
        .unwrap()
        .clone();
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
