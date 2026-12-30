// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// FromSoftware dvdbnd (BDF3 + .bhd5), DCX (DFLT zlib), and BND3 (0x5c/0x7c LE) reader.
// Binary layouts refactored from Peanuts Native's packer/shader_split.py (bhd5_entries, undcx, bnd3_members).

use std::io::{Read, Seek};

use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

use crate::error::ArchiveError;
use crate::scanner::{checked_sub_range, read_bounded_vec};

/// Magic of a FromSoftware `dvdbnd` data archive (`.bdt`).
pub const BDF3_MAGIC: [u8; 4] = *b"BDF3";
/// Magic of a FromSoftware `dvdbnd` hash index (`.bhd5`).
pub const BHD5_MAGIC: [u8; 4] = *b"BHD5";
/// Magic of a FromSoftware `DCX` compression container.
pub const DCX_MAGIC: [u8; 4] = *b"DCX\0";
/// Magic of a FromSoftware `BND3` binder archive.
pub const BND3_MAGIC: [u8; 4] = *b"BND3";

/// Hard upper bound on `.bhd5` entry count to prevent OOM on crafted indexes.
pub const DEFAULT_MAX_BHD5_ENTRIES: usize = 1_000_000;
/// Hard upper bound on `BND3` entry count.
pub const DEFAULT_MAX_BND3_ENTRIES: usize = 100_000;

/// Single entry in a `.bhd5` index pointing into the paired `.bdt` archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bhd5Entry {
    pub hash: u32,
    pub offset: u64,
    pub size: u32,
}

/// Single uncompressed member descriptor in a `BND3` archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bnd3Entry {
    pub name: String,
    pub offset: u64,
    pub size: usize,
}

#[inline]
fn u32_le(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn i32_le(d: &[u8], off: usize) -> Option<i32> {
    d.get(off..off + 4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn u64_le(d: &[u8], off: usize) -> Option<u64> {
    d.get(off..off + 8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

#[inline]
fn u32_be(d: &[u8], off: usize) -> Option<u32> {
    d.get(off..off + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
}

fn decode_shift_jis_lossy(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            out.push(b as char);
            i += 1;
        } else if (0xa1..=0xdf).contains(&b) {
            // Half-width katakana maps directly into U+FF61..=U+FF9F.
            out.push(char::from_u32(0xff61 + (b - 0xa1) as u32).unwrap_or('\u{FFFD}'));
            i += 1;
        } else {
            // Double-byte lead byte; replace without adding an external charset crate.
            out.push('\u{FFFD}');
            i += if i + 1 < bytes.len() { 2 } else { 1 };
        }
    }
    out
}

/// Parses a little-endian `BHD5` index (`BHD5\xff`) into its entry list.
pub fn parse_bhd5(data: &[u8]) -> Result<Vec<Bhd5Entry>, ArchiveError> {
    parse_bhd5_with_limit(data, DEFAULT_MAX_BHD5_ENTRIES)
}

/// Parses a little-endian `BHD5` index with an explicit maximum entry count.
pub fn parse_bhd5_with_limit(
    data: &[u8],
    max_entries: usize,
) -> Result<Vec<Bhd5Entry>, ArchiveError> {
    if data.len() < 0x20 {
        return Err(ArchiveError::TruncatedHeader {
            format: "BHD5",
            expected: 0x20,
            actual: data.len(),
        });
    }
    if data[..4] != BHD5_MAGIC || data[4] != 0xff {
        return Err(ArchiveError::InvalidMagic {
            format: "BHD5",
            found: data[..4].try_into().unwrap(),
        });
    }
    let nb = u32_le(data, 0x10).unwrap() as usize;
    let tab = u64_le(data, 0x18).unwrap();
    let bucket_bytes =
        (nb as u64)
            .checked_mul(16)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "BHD5",
                detail: format!("bucket count {nb} * 16 overflows u64"),
            })?;
    checked_sub_range("BHD5", data.len() as u64, tab, bucket_bytes)?;

    let tab_usize = usize::try_from(tab).map_err(|_| ArchiveError::OutOfBounds {
        format: "BHD5",
        detail: format!("bucket table offset {tab:#x} exceeds addressable space"),
    })?;
    let mut entries = Vec::new();
    for i in 0..nb {
        let bo = tab_usize + i * 16;
        let count = u32_le(data, bo).unwrap() as usize;
        let at = u64_le(data, bo + 8).unwrap();
        let ent_bytes =
            (count as u64)
                .checked_mul(16)
                .ok_or_else(|| ArchiveError::IntegerOverflow {
                    format: "BHD5",
                    detail: format!("bucket {i} count {count} * 16 overflows u64"),
                })?;
        checked_sub_range("BHD5", data.len() as u64, at, ent_bytes)?;
        if entries.len().saturating_add(count) > max_entries {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "BHD5",
                claimed: entries.len().saturating_add(count) as u64,
                limit: max_entries as u64,
            });
        }
        let at_usize = at as usize;
        for j in 0..count {
            let eo = at_usize + j * 16;
            entries.push(Bhd5Entry {
                hash: u32_le(data, eo).unwrap(),
                size: u32_le(data, eo + 4).unwrap(),
                offset: u64_le(data, eo + 8).unwrap(),
            });
        }
    }
    Ok(entries)
}

/// Reads and parses a `.bhd5` index from a seekable reader bounded by `max_bytes`.
pub fn parse_bhd5_reader<R: Read + Seek + ?Sized>(
    reader: &mut R,
    total_len: u64,
    max_bytes: usize,
) -> Result<Vec<Bhd5Entry>, ArchiveError> {
    let data = read_bounded_vec(reader, "BHD5", 0, total_len, max_bytes)?;
    parse_bhd5(&data)
}

/// Decompresses a FromSoftware `DCX\0` container using the `DFLT` (zlib) codec.
pub fn decode_dcx(data: &[u8], max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
    if data.len() < 0x4c {
        return Err(ArchiveError::TruncatedHeader {
            format: "DCX",
            expected: 0x4c,
            actual: data.len(),
        });
    }
    if data[..4] != DCX_MAGIC {
        return Err(ArchiveError::InvalidMagic {
            format: "DCX",
            found: data[..4].try_into().unwrap(),
        });
    }
    if &data[0x28..0x2c] != b"DFLT" || &data[0x44..0x48] != b"DCA\0" {
        return Err(ArchiveError::UnsupportedCompression {
            format: "DCX",
            method: String::from_utf8_lossy(&data[0x28..0x2c]).into_owned(),
        });
    }
    let uncomp_len = u32_be(data, 0x1c).unwrap() as usize;
    let comp_len = u32_be(data, 0x20).unwrap() as usize;
    if uncomp_len > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "DCX",
            claimed: uncomp_len as u64,
            limit: max_bytes as u64,
        });
    }
    checked_sub_range("DCX", data.len() as u64, 0x4c, comp_len as u64)?;
    let out = decompress_to_vec_zlib_with_limit(
        &data[0x4c..0x4c + comp_len],
        max_bytes.min(uncomp_len.max(1)),
    )
    .map_err(|e| ArchiveError::CorruptData {
        format: "DCX",
        detail: format!("zlib inflate failed: {e:?}"),
    })?;
    if out.len() != uncomp_len {
        return Err(ArchiveError::UnexpectedEof {
            format: "DCX",
            expected: uncomp_len as u64,
            decoded: out.len() as u64,
        });
    }
    Ok(out)
}

/// Parses a little-endian `BND3` archive in format `0x5c` or `0x7c`.
pub fn parse_bnd3_entries(data: &[u8]) -> Result<Vec<Bnd3Entry>, ArchiveError> {
    if data.len() < 0x20 {
        return Err(ArchiveError::TruncatedHeader {
            format: "BND3",
            expected: 0x20,
            actual: data.len(),
        });
    }
    if data[..4] != BND3_MAGIC {
        return Err(ArchiveError::InvalidMagic {
            format: "BND3",
            found: data[..4].try_into().unwrap(),
        });
    }
    let fmt = data[12];
    let big_endian = data[13];
    if !matches!(fmt, 0x5c | 0x7c) || big_endian != 0 {
        return Err(ArchiveError::UnsupportedCodec {
            format: "BND3",
            codec: fmt,
        });
    }
    let count_raw = i32_le(data, 0x10).unwrap();
    if count_raw < 0 {
        return Err(ArchiveError::CorruptData {
            format: "BND3",
            detail: format!("negative entry count {count_raw}"),
        });
    }
    let count = count_raw as usize;
    if count > DEFAULT_MAX_BND3_ENTRIES {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "BND3",
            claimed: count as u64,
            limit: DEFAULT_MAX_BND3_ENTRIES as u64,
        });
    }
    let table_bytes =
        (count as u64)
            .checked_mul(28)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "BND3",
                detail: format!("entry count {count} * 28 overflows u64"),
            })?;
    checked_sub_range("BND3", data.len() as u64, 0x20, table_bytes)?;

    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let eo = 0x20 + 28 * i;
        let len_raw = i32_le(data, eo + 4).unwrap();
        let off = u64_le(data, eo + 8).unwrap();
        let nm_off = u32_le(data, eo + 20).unwrap() as usize;
        let uncomp_raw = i32_le(data, eo + 24).unwrap();
        if len_raw < 0 || uncomp_raw < 0 {
            return Err(ArchiveError::CorruptData {
                format: "BND3",
                detail: format!("entry {i} has negative size ({len_raw} / {uncomp_raw})"),
            });
        }
        if len_raw != uncomp_raw {
            return Err(ArchiveError::UnsupportedCompression {
                format: "BND3",
                method: format!("compressed entry {i} ({len_raw} of {uncomp_raw})"),
            });
        }
        let len = len_raw as usize;
        checked_sub_range("BND3", data.len() as u64, off, len as u64)?;
        if nm_off >= data.len() {
            return Err(ArchiveError::OutOfBounds {
                format: "BND3",
                detail: format!(
                    "entry {i} name offset {nm_off:#x} exceeds length {:#x}",
                    data.len()
                ),
            });
        }
        let name_window = &data[nm_off..(data.len()).min(nm_off.saturating_add(4096))];
        let nul =
            name_window
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| ArchiveError::InvalidName {
                    format: "BND3",
                    detail: format!("entry {i} name is not NUL-terminated within 4096 bytes"),
                })?;
        let raw_name = decode_shift_jis_lossy(&data[nm_off..nm_off + nul]).replace('\\', "/");
        let name = raw_name
            .split_once("/Source/")
            .map_or(raw_name.as_str(), |(_, rest)| rest)
            .to_string();
        entries.push(Bnd3Entry {
            name,
            offset: off,
            size: len,
        });
    }
    Ok(entries)
}

/// Bounded streaming reader over a FromSoftware `.bdt` archive indexed by `.bhd5`.
pub struct BdtReader<R> {
    reader: R,
    total_size: u64,
    entries: Vec<Bhd5Entry>,
}

impl<R: Read + Seek> BdtReader<R> {
    /// Opens a `.bdt` stream paired with its already-parsed `.bhd5` entry list.
    pub fn open(reader: R, total_size: u64, mut entries: Vec<Bhd5Entry>) -> Self {
        entries.sort_by_key(|e| e.offset);
        Self {
            reader,
            total_size,
            entries,
        }
    }

    /// Returns the sorted `.bhd5` entries.
    #[inline]
    pub fn entries(&self) -> &[Bhd5Entry] {
        &self.entries
    }

    /// Peeks up to `max_head` bytes from the start of an entry without allocating the full payload.
    pub fn peek_entry_head(
        &mut self,
        entry: &Bhd5Entry,
        max_head: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        checked_sub_range("BDT", self.total_size, entry.offset, entry.size as u64)?;
        let n = (entry.size as usize).min(max_head);
        read_bounded_vec(&mut self.reader, "BDT", entry.offset, n as u64, max_head)
    }

    /// Streams a single entry's raw bytes from the `.bdt`, enforcing bounds and `max_bytes`.
    pub fn read_entry(
        &mut self,
        entry: &Bhd5Entry,
        max_bytes: usize,
    ) -> Result<Vec<u8>, ArchiveError> {
        checked_sub_range("BDT", self.total_size, entry.offset, entry.size as u64)?;
        read_bounded_vec(
            &mut self.reader,
            "BDT",
            entry.offset,
            entry.size as u64,
            max_bytes,
        )
    }
}

/// Builds a synthetic little-endian `.bhd5` index for unit tests.
pub fn build_bhd5(entries: &[Bhd5Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&BHD5_MAGIC);
    out.push(0xff);
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // file size patched below
    out.extend_from_slice(&1u32.to_le_bytes()); // 1 bucket
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x20u64.to_le_bytes()); // bucket table at 0x20
    // Bucket 0 at 0x20: entries follow at 0x30
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x30u64.to_le_bytes());
    for e in entries {
        out.extend_from_slice(&e.hash.to_le_bytes());
        out.extend_from_slice(&e.size.to_le_bytes());
        out.extend_from_slice(&e.offset.to_le_bytes());
    }
    let total = out.len() as u32;
    out[0x0c..0x10].copy_from_slice(&total.to_le_bytes());
    out
}

/// Builds a synthetic `DCX\0` (`DFLT`) container wrapping `payload` for unit tests.
pub fn build_dcx_dflt(payload: &[u8]) -> Vec<u8> {
    let comp = miniz_oxide::deflate::compress_to_vec_zlib(payload, 6);
    let mut out = vec![0u8; 0x4c];
    out[0..4].copy_from_slice(&DCX_MAGIC);
    out[0x18..0x1c].copy_from_slice(b"DCS\0");
    out[0x1c..0x20].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    out[0x20..0x24].copy_from_slice(&(comp.len() as u32).to_be_bytes());
    out[0x24..0x28].copy_from_slice(b"DCP\0");
    out[0x28..0x2c].copy_from_slice(b"DFLT");
    out[0x44..0x48].copy_from_slice(b"DCA\0");
    out[0x48..0x4c].copy_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&comp);
    out
}

/// Builds a synthetic `BND3` (format `0x7c`, LE) archive for unit tests.
pub fn build_bnd3(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = vec![0u8; 0x20 + 28 * members.len()];
    out[0..4].copy_from_slice(&BND3_MAGIC);
    out[4..12].copy_from_slice(b"07D7R6\0\0");
    out[12] = 0x7c;
    out[13] = 0;
    out[0x10..0x14].copy_from_slice(&(members.len() as i32).to_le_bytes());

    let mut name_offs = Vec::with_capacity(members.len());
    for (name, _) in members {
        name_offs.push(out.len() as u32);
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    let header_end = out.len() as i32;
    out[0x14..0x18].copy_from_slice(&header_end.to_le_bytes());

    for (i, (_, data)) in members.iter().enumerate() {
        let data_off = out.len() as u64;
        out.extend_from_slice(data);
        let eo = 0x20 + 28 * i;
        out[eo] = 0x40;
        out[eo + 4..eo + 8].copy_from_slice(&(data.len() as i32).to_le_bytes());
        out[eo + 8..eo + 16].copy_from_slice(&data_off.to_le_bytes());
        out[eo + 16..eo + 20].copy_from_slice(&(i as i32).to_le_bytes());
        out[eo + 20..eo + 24].copy_from_slice(&name_offs[i].to_le_bytes());
        out[eo + 24..eo + 28].copy_from_slice(&(data.len() as i32).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn roundtrip_bhd5_dcx_bnd3_and_bdt() {
        let bnd = build_bnd3(&[
            (r"N:\FRPG\Source\Shader\test.vpo", b"hello-vertex"),
            ("plain.fpo", b"hello-pixel"),
        ]);
        let dcx = build_dcx_dflt(&bnd);
        let mut bdt = BDF3_MAGIC.to_vec();
        bdt.resize(0x20, 0);
        let off = bdt.len() as u64;
        bdt.extend_from_slice(&dcx);

        let bhd = build_bhd5(&[Bhd5Entry {
            hash: 0xdead_beef,
            offset: off,
            size: dcx.len() as u32,
        }]);
        let ents = parse_bhd5(&bhd).unwrap();
        assert_eq!(ents.len(), 1);
        assert_eq!(ents[0].hash, 0xdead_beef);

        let total = bdt.len() as u64;
        let mut reader = BdtReader::open(Cursor::new(bdt), total, ents);
        let entry = reader.entries()[0];
        let raw = reader.read_entry(&entry, 1 << 20).unwrap();
        let inflated = decode_dcx(&raw, 1 << 20).unwrap();
        let members = parse_bnd3_entries(&inflated).unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].name, "Shader/test.vpo");
        assert_eq!(
            &inflated[members[0].offset as usize..members[0].offset as usize + members[0].size],
            b"hello-vertex"
        );
        assert_eq!(members[1].name, "plain.fpo");
    }

    #[test]
    fn rejects_bounds_and_invalid_codecs() {
        // BHD5 truncated
        assert!(parse_bhd5(b"BHD5\xff").is_err());
        // BHD5 bucket out of bounds
        let mut bad_bhd = build_bhd5(&[]);
        bad_bhd[0x18..0x20].copy_from_slice(&0xffff_u64.to_le_bytes());
        assert!(matches!(
            parse_bhd5(&bad_bhd),
            Err(ArchiveError::OutOfBounds { format: "BHD5", .. })
        ));
        // DCX non-DFLT method
        let mut bad_dcx = build_dcx_dflt(b"abc");
        bad_dcx[0x28..0x2c].copy_from_slice(b"EDGE");
        assert!(matches!(
            decode_dcx(&bad_dcx, 1024),
            Err(ArchiveError::UnsupportedCompression { format: "DCX", .. })
        ));
        // DCX size cap
        let dcx = build_dcx_dflt(&vec![7u8; 256]);
        assert!(matches!(
            decode_dcx(&dcx, 64),
            Err(ArchiveError::SizeLimitExceeded { format: "DCX", .. })
        ));
        // BND3 unsupported format byte
        let mut bad_bnd = build_bnd3(&[("a", b"x")]);
        bad_bnd[12] = 0x78;
        assert!(matches!(
            parse_bnd3_entries(&bad_bnd),
            Err(ArchiveError::UnsupportedCodec {
                format: "BND3",
                codec: 0x78
            })
        ));
        // BND3 compressed entry rejected
        let mut comp_bnd = build_bnd3(&[("a", b"xxxx")]);
        comp_bnd[0x20 + 24..0x20 + 28].copy_from_slice(&8i32.to_le_bytes());
        assert!(matches!(
            parse_bnd3_entries(&comp_bnd),
            Err(ArchiveError::UnsupportedCompression { format: "BND3", .. })
        ));
        // BDT out-of-bounds read
        let mut reader = BdtReader::open(
            Cursor::new(vec![0u8; 16]),
            16,
            vec![Bhd5Entry {
                hash: 1,
                offset: 12,
                size: 8,
            }],
        );
        let e = reader.entries()[0];
        assert!(matches!(
            reader.read_entry(&e, 1024),
            Err(ArchiveError::OutOfBounds { format: "BDT", .. })
        ));
    }
}
