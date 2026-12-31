// SPDX-License-Identifier: GPL-3.0-only
//
// PhyreEngine's `kit!` archive: an index (`Data.kit`) and its parts (`Data.kit.0`, `.1`, ...) beside it.
// The same format as packer/formats/ssr_kit.py.
//
// Index (little endian): `kit!`, +0x10 u64 length of the hash table that follows the header, +0x18 u32 file count, +0x1c u32
// part count; the file records are its last bytes, before the closing `!tik`. A record is 0x38 bytes: {u32 name hash, u32
// flags, u16 part, u32 offset, u16, u64 stored length, u64 length, SHA-1, u32}. Flag 8: the file is a chain of {u32 length,
// LZ4 block}, each of 64 KB decoded but the last, and each may refer back to the ones before it. Without the flag it is
// stored as it is.

use std::io::{Read, Seek, SeekFrom};

use crate::error::ArchiveError;
use crate::lz4_block::lz4_raw;
use crate::scanner::checked_sub_range;

/// Magic of the index file (`"kit!"`). The parts have none.
pub const KIT_MAGIC: [u8; 4] = *b"kit!";
/// Closing magic of the index file (`"!tik"`).
pub const KIT_END_MAGIC: [u8; 4] = *b"!tik";

const FORMAT: &str = "kit!";
const RECORD: usize = 0x38;
const FLAG_LZ4: u32 = 8;
const BLOCK: usize = 0x10000;
/// No 64 KB LZ4 block is stored in more (`LZ4_compressBound`).
const BLOCK_STORED_MAX: usize = BLOCK + BLOCK / 255 + 16;
/// No LZ4 match reaches back further.
const HISTORY: usize = 65535;

/// One file of the archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KitEntry {
    pub part: u32,
    pub offset: u32,
    /// Hash of the file's name; the archive holds no names.
    pub name: u32,
    pub lz4: bool,
    pub stored: u64,
    pub size: u64,
}

fn corrupt(detail: impl Into<String>) -> ArchiveError {
    ArchiveError::CorruptData {
        format: FORMAT,
        detail: detail.into(),
    }
}

/// The files of an index, by part and then by offset.
pub fn parse_kit_index(index: &[u8]) -> Result<Vec<KitEntry>, ArchiveError> {
    let u32_at = |d: &[u8], o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let u64_at = |d: &[u8], o: usize| u64::from_le_bytes(d[o..o + 8].try_into().unwrap());
    if index.len() < 0x24 || !index.starts_with(&KIT_MAGIC) || !index.ends_with(&KIT_END_MAGIC) {
        return Err(corrupt("not an index"));
    }
    let count = u32_at(index, 0x18) as usize;
    let parts = u32_at(index, 0x1c);
    let end = index.len() - 4;
    let start = count
        .checked_mul(RECORD)
        .and_then(|n| end.checked_sub(n))
        .filter(|s| *s >= 0x20)
        .ok_or_else(|| corrupt(format!("{count} files do not fit in the index")))?;
    let mut out = Vec::with_capacity(count);
    for r in index[start..end].chunks_exact(RECORD) {
        let e = KitEntry {
            name: u32_at(r, 0),
            lz4: u32_at(r, 4) & FLAG_LZ4 != 0,
            part: u32::from(u16::from_le_bytes([r[8], r[9]])),
            offset: u32_at(r, 10), // unaligned
            stored: u64_at(r, 16),
            size: u64_at(r, 24),
        };
        if e.part >= parts {
            return Err(corrupt(format!(
                "file {:08x} is in part {} of {parts}",
                e.name, e.part
            )));
        }
        if !e.lz4 && e.stored != e.size {
            return Err(corrupt(format!(
                "file {:08x} is stored in {} of {} bytes",
                e.name, e.stored, e.size
            )));
        }
        out.push(e);
    }
    out.sort_unstable();
    Ok(out)
}

/// Decodes one file from its part, or gives `None` when `wanted` turns down its first 64 KB. A file nobody wants costs one
/// block, whatever its size; one that is wanted must fit in `max_bytes`.
pub fn read_kit_entry<R: Read + Seek + ?Sized>(
    part: &mut R,
    part_len: u64,
    e: &KitEntry,
    max_bytes: usize,
    wanted: impl FnOnce(&[u8]) -> bool,
) -> Result<Option<Vec<u8>>, ArchiveError> {
    checked_sub_range(FORMAT, part_len, u64::from(e.offset), e.stored)?;
    if e.size == 0 {
        return Ok(None);
    }
    part.seek(SeekFrom::Start(u64::from(e.offset)))?;
    let first = e.size.min(BLOCK as u64) as usize;
    let mut out = Vec::with_capacity(first);
    let mut left = e.stored;
    let mut packed = Vec::new();
    next_block(part, e, &mut left, &mut packed, &mut out, first)?;
    if !wanted(&out) {
        return Ok(None);
    }
    if e.size > max_bytes as u64 {
        return Err(ArchiveError::SizeLimitExceeded {
            format: FORMAT,
            claimed: e.size,
            limit: max_bytes as u64,
        });
    }
    let size = e.size as usize;
    out.try_reserve_exact(size - first)
        .map_err(|_| corrupt("allocation failed"))?;
    while out.len() < size {
        let n = (size - out.len()).min(BLOCK);
        next_block(part, e, &mut left, &mut packed, &mut out, n)?;
    }
    Ok(Some(out))
}

/// Appends the next `n` decoded bytes of `e` to `out`; `left` counts down its stored bytes.
fn next_block<R: Read + ?Sized>(
    part: &mut R,
    e: &KitEntry,
    left: &mut u64,
    packed: &mut Vec<u8>,
    out: &mut Vec<u8>,
    n: usize,
) -> Result<(), ArchiveError> {
    let at = out.len();
    if !e.lz4 {
        out.resize(at + n, 0);
        part.read_exact(&mut out[at..])?;
        return Ok(());
    }
    let short = || corrupt(format!("file {:08x} has an invalid block", e.name));
    *left = left.checked_sub(4).ok_or_else(short)?;
    let mut head = [0u8; 4];
    part.read_exact(&mut head)?;
    let len = u32::from_le_bytes(head) as usize;
    if len == 0 || len > BLOCK_STORED_MAX {
        return Err(short());
    }
    *left = left.checked_sub(len as u64).ok_or_else(short)?;
    packed.resize(len, 0);
    part.read_exact(packed)?;

    // Blocks are linked: decode after the last 64 KB of what is there.
    let from = at.saturating_sub(HISTORY);
    let mut window = Vec::with_capacity(at - from + n);
    window.extend(out[from..].iter().map(|b| core::mem::MaybeUninit::new(*b)));
    window.resize(at - from + n, core::mem::MaybeUninit::new(0));
    let end = lz4_raw::decode_after(packed, &mut window, at - from).map_err(|_| short())?;
    if end != window.len() {
        return Err(short());
    }
    // SAFETY: every element of `window` was made with `MaybeUninit::new`.
    out.extend(
        window[at - from..]
            .iter()
            .map(|b| unsafe { b.assume_init() }),
    );
    Ok(())
}

/// Builds an index and its parts for tests: per part `(name hash, bytes, stored as LZ4)`.
pub fn build_kit(parts: &[&[(u32, &[u8], bool)]]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let count: usize = parts.iter().map(|p| p.len()).sum();
    let mut index = KIT_MAGIC.to_vec();
    index.extend([1u32, 1, 1].iter().flat_map(|v| v.to_le_bytes()));
    index.extend(0x40u64.to_le_bytes());
    index.extend((count as u32).to_le_bytes());
    index.extend((parts.len() as u32).to_le_bytes());
    index.extend([0u8; 0x40]);
    let mut blobs = Vec::new();
    for (p, files) in parts.iter().enumerate() {
        let mut blob = Vec::new();
        for (name, data, lz4) in *files {
            let offset = blob.len();
            if *lz4 {
                for b in data.chunks(BLOCK) {
                    let c = crate::lz4_block::compress_lz4_block(b);
                    blob.extend((c.len() as u32).to_le_bytes());
                    blob.extend(c);
                }
            } else {
                blob.extend_from_slice(data);
            }
            index.extend(name.to_le_bytes());
            index.extend((1 | if *lz4 { FLAG_LZ4 } else { 0 }).to_le_bytes());
            index.extend((p as u16).to_le_bytes());
            index.extend((offset as u32).to_le_bytes());
            index.extend([0u8; 2]);
            index.extend(((blob.len() - offset) as u64).to_le_bytes());
            index.extend((data.len() as u64).to_le_bytes());
            index.extend([0u8; 24]);
        }
        blobs.push(blob);
    }
    index.extend(KIT_END_MAGIC);
    (index, blobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn read(blob: &[u8], e: &KitEntry, max: usize) -> Result<Option<Vec<u8>>, ArchiveError> {
        read_kit_entry(&mut Cursor::new(blob), blob.len() as u64, e, max, |_| true)
    }

    #[test]
    fn a_record_has_its_offset_right_after_the_part() {
        let mut index = KIT_MAGIC.to_vec();
        index.extend([0; 0x14]);
        index.extend([1u32, 3].map(u32::to_le_bytes).concat());
        index.extend(0x1234_5678u32.to_le_bytes()); // name
        index.extend(9u32.to_le_bytes()); // flags
        index.extend([2, 0, 0x44, 0x33, 0x22, 0x11, 0, 0]); // part, offset, padding
        index.extend([0x50u64, 0x60].map(u64::to_le_bytes).concat());
        index.extend([0; 24]);
        index.extend(KIT_END_MAGIC);
        let want = KitEntry {
            part: 2,
            offset: 0x1122_3344,
            name: 0x1234_5678,
            lz4: true,
            stored: 0x50,
            size: 0x60,
        };
        assert_eq!(parse_kit_index(&index).unwrap(), [want]);
    }

    #[test]
    fn stored_and_chained_files_of_every_part() {
        let long: Vec<u8> = (0..200_000u32).map(|i| (i / 7) as u8).collect();
        let (index, parts) = build_kit(&[
            &[(1, b"{}", false), (2, &long, true)],
            &[(3, &long, false), (4, b"", false)],
        ]);
        let files = parse_kit_index(&index).unwrap();
        assert_eq!(
            files.iter().map(|e| (e.part, e.name)).collect::<Vec<_>>(),
            [(0, 1), (0, 2), (1, 3), (1, 4)]
        );
        assert_eq!(read(&parts[0], &files[0], 2).unwrap().unwrap(), b"{}");
        assert_eq!(
            read(&parts[0], &files[1], long.len()).unwrap().unwrap(),
            long
        );
        assert_eq!(
            read(&parts[1], &files[2], long.len()).unwrap().unwrap(),
            long
        );
        assert_eq!(read(&parts[1], &files[3], 0).unwrap(), None);
    }

    #[test]
    fn a_block_refers_to_the_one_before_it() {
        let first: Vec<u8> = (0..BLOCK).map(|i| ((i * 31) >> 3) as u8).collect();
        let c = crate::lz4_block::compress_lz4_block(&first);
        // token: no literals, match of 4 + 15 + 6 = 25 bytes, 65535 back; then 5 literals
        let linked = [0x0f, 0xff, 0xff, 6, 0x50, b'a', b'b', b'c', b'd', b'e'];
        let mut blob = (c.len() as u32).to_le_bytes().to_vec();
        blob.extend(&c);
        blob.extend((linked.len() as u32).to_le_bytes());
        blob.extend(linked);
        let e = KitEntry {
            part: 0,
            offset: 0,
            name: 1,
            lz4: true,
            stored: blob.len() as u64,
            size: BLOCK as u64 + 30,
        };
        let mut want = first.clone();
        want.extend_from_slice(&first[1..26]);
        want.extend(b"abcde");
        assert_eq!(read(&blob, &e, 1 << 20).unwrap().unwrap(), want);
    }

    #[test]
    fn an_unwanted_file_costs_one_block_and_no_limit() {
        let long = vec![7u8; 300_000];
        let (index, parts) = build_kit(&[&[(1, &long, true)]]);
        let e = parse_kit_index(&index).unwrap()[0];
        let mut seen = 0;
        let r = read_kit_entry(
            &mut Cursor::new(&parts[0]),
            parts[0].len() as u64,
            &e,
            10,
            |b| {
                seen = b.len();
                false
            },
        );
        assert_eq!((r.unwrap(), seen), (None, BLOCK));
        assert!(matches!(
            read(&parts[0], &e, 10),
            Err(ArchiveError::SizeLimitExceeded { .. })
        ));
    }

    #[test]
    fn damaged_archives_are_refused() {
        let long: Vec<u8> = (0..200_000u32).map(|i| (i / 7) as u8).collect();
        let (index, parts) = build_kit(&[&[(1, &long, true), (2, b"abc", false)]]);
        let files = parse_kit_index(&index).unwrap();
        for (at, bytes) in [(0x18, 0xffffu32), (0x18, u32::MAX), (0x1c, 0)] {
            let mut bad = index.clone();
            bad[at..at + 4].copy_from_slice(&bytes.to_le_bytes());
            assert!(parse_kit_index(&bad).is_err(), "{at:#x}");
        }
        for bad in [&index[..index.len() - 1], &index[..0x20], b"kit!!tik", b""] {
            assert!(parse_kit_index(bad).is_err());
        }
        let mut stored = index.clone();
        let size = stored.len() - 4 - RECORD + 24; // the last record's length
        stored[size] = 9;
        assert!(parse_kit_index(&stored).is_err());

        let blob = &parts[0];
        assert!(read(&blob[..blob.len() / 2], &files[0], 1 << 20).is_err());
        for len in [0u32, 1, u32::MAX] {
            let mut bad = blob.clone();
            bad[..4].copy_from_slice(&len.to_le_bytes());
            assert!(read(&bad, &files[0], 1 << 20).is_err(), "{len}");
        }
        let cut = KitEntry {
            stored: files[0].stored - 1,
            ..files[0]
        };
        assert!(read(blob, &cut, 1 << 20).is_err());
        let more = KitEntry {
            size: files[0].size + 1,
            ..files[0]
        };
        assert!(read(blob, &more, 1 << 20).is_err());
    }
}
