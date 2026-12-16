// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Nintendo Switch NSO0 executable image decompressor (`text + ro + data`, without `bss`).

use sha2::{Digest, Sha256};

use crate::error::ArchiveError;
use crate::lz4_block::{decompress_lz4_block, LZ4_MAX_RATIO};

/// Nintendo Switch NSO0 header magic (`"NSO0"`).
pub const NSO_MAGIC: [u8; 4] = *b"NSO0";

const NSO_HEADER_SIZE: usize = 0x100;
const NSO_ZSTD_FLAG: u32 = 1 << 7;
const NSO_SEGMENT_SIZE_MAX: usize = 0x7FFF_FFFF;

#[inline]
fn read_u32_le(d: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(d[off..off + 4].try_into().unwrap())
}

/// Parses an `NSO0` header, validates segment bounds, and returns the zero-filled
/// uncompressed memory image (`text + ro + data`, capped at `max_bytes`).
pub fn decompress_nso_image(raw: &[u8], max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
    if raw.len() >= 4 && raw[0..4] != NSO_MAGIC {
        return Err(ArchiveError::InvalidMagic {
            format: "NSO0",
            found: [raw[0], raw[1], raw[2], raw[3]],
        });
    }
    if raw.len() < NSO_HEADER_SIZE {
        return Err(ArchiveError::TruncatedHeader {
            format: "NSO0",
            expected: NSO_HEADER_SIZE,
            actual: raw.len(),
        });
    }

    let flags = read_u32_le(raw, 0x0c);
    let mut segments = [(0usize, 0usize, 0usize, 0usize); 3];
    let mut total_len = 0usize;

    for (i, slot) in segments.iter_mut().enumerate() {
        let seg_hdr = 0x10 + i * 0x10;
        let file_off_u32 = read_u32_le(raw, seg_hdr);
        let mem_off_u32 = read_u32_le(raw, seg_hdr + 4);
        let decomp_size_u32 = read_u32_le(raw, seg_hdr + 8);
        let comp_size_u32 = read_u32_le(raw, 0x60 + i * 4);

        let compressed = (flags >> i) & 1 != 0;
        if compressed && (flags & NSO_ZSTD_FLAG) != 0 {
            return Err(ArchiveError::UnsupportedCompression {
                format: "NSO0",
                method: "ZBIC".to_string(),
            });
        }

        let decomp_size = decomp_size_u32 as usize;
        if decomp_size > NSO_SEGMENT_SIZE_MAX {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "NSO0",
                claimed: decomp_size as u64,
                limit: NSO_SEGMENT_SIZE_MAX as u64,
            });
        }

        let stored_size_u32 = if compressed { comp_size_u32 } else { decomp_size_u32 };
        let file_end_u32 = file_off_u32
            .checked_add(stored_size_u32)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NSO0",
                detail: format!("segment {i} file_off + stored_size overflow"),
            })?;
        let file_off = file_off_u32 as usize;
        let stored_size = stored_size_u32 as usize;
        let file_end = file_end_u32 as usize;
        if file_end > raw.len() {
            return Err(ArchiveError::OutOfBounds {
                format: "NSO0",
                detail: format!(
                    "segment {i} ({file_off:#x}..{file_end:#x}) exceeds input length ({:#x})",
                    raw.len()
                ),
            });
        }

        let mem_end_u32 = mem_off_u32
            .checked_add(decomp_size_u32)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "NSO0",
                detail: format!("segment {i} mem_off + decomp_size overflow"),
            })?;
        let mem_off = mem_off_u32 as usize;
        let mem_end = mem_end_u32 as usize;
        total_len = total_len.max(mem_end);
        *slot = (file_off, mem_off, decomp_size, stored_size);
    }

    if total_len > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "NSO0",
            claimed: total_len as u64,
            limit: max_bytes as u64,
        });
    }

    let max_file_span = (raw.len() as u64).saturating_mul(LZ4_MAX_RATIO);
    if (total_len as u64) > max_file_span {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "NSO0",
            claimed: total_len as u64,
            limit: max_file_span,
        });
    }

    let mut image = vec![0u8; total_len];
    for (i, &(file_off, mem_off, decomp_size, stored_size)) in segments.iter().enumerate() {
        let compressed = (flags >> i) & 1 != 0;
        let check_hash = (flags >> (3 + i)) & 1 != 0;

        if decomp_size == 0 {
            if check_hash {
                let got = Sha256::digest([]);
                let exp = &raw[0xa0 + i * 0x20..0xc0 + i * 0x20];
                if got.as_slice() != exp {
                    return Err(ArchiveError::HashMismatch {
                        format: "NSO0",
                        detail: format!("segment {i} SHA-256 mismatch"),
                    });
                }
            }
            continue;
        }

        let src = &raw[file_off..file_off + stored_size];
        if compressed {
            let dec = decompress_lz4_block(src, decomp_size, max_bytes)?;
            if check_hash {
                let got = Sha256::digest(&dec);
                let exp = &raw[0xa0 + i * 0x20..0xc0 + i * 0x20];
                if got.as_slice() != exp {
                    return Err(ArchiveError::HashMismatch {
                        format: "NSO0",
                        detail: format!("segment {i} SHA-256 mismatch"),
                    });
                }
            }
            image[mem_off..mem_off + decomp_size].copy_from_slice(&dec);
        } else {
            if check_hash {
                let got = Sha256::digest(src);
                let exp = &raw[0xa0 + i * 0x20..0xc0 + i * 0x20];
                if got.as_slice() != exp {
                    return Err(ArchiveError::HashMismatch {
                        format: "NSO0",
                        detail: format!("segment {i} SHA-256 mismatch"),
                    });
                }
            }
            image[mem_off..mem_off + decomp_size].copy_from_slice(src);
        }
    }

    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lz4_block::compress_lz4_block;

    fn build_synthetic_nso(
        text: &[u8],
        ro: &[u8],
        data: &[u8],
        compress_mask: u32,
        check_hashes: bool,
    ) -> Vec<u8> {
        let mut flags = compress_mask & 0b111;
        if check_hashes {
            flags |= 0b111 << 3;
        }

        let segs_plain = [text, ro, data];
        let mut stored_blobs = Vec::with_capacity(3);
        for (i, &plain) in segs_plain.iter().enumerate() {
            if (flags >> i) & 1 != 0 {
                stored_blobs.push(compress_lz4_block(plain));
            } else {
                stored_blobs.push(plain.to_vec());
            }
        }

        let text_mo = 0usize;
        let ro_mo = (text.len() + 0xfff) & !0xfff;
        let data_mo = ro_mo + ((ro.len() + 0xfff) & !0xfff);
        let mem_offs = [text_mo, ro_mo, data_mo];

        let mut hdr = vec![0u8; NSO_HEADER_SIZE];
        hdr[0..4].copy_from_slice(&NSO_MAGIC);
        hdr[0x0c..0x10].copy_from_slice(&flags.to_le_bytes());

        let mut cur_fo = NSO_HEADER_SIZE;
        let mut body = Vec::new();
        for i in 0..3 {
            let fo = cur_fo as u32;
            let mo = mem_offs[i] as u32;
            let sz = segs_plain[i].len() as u32;
            let comp = stored_blobs[i].len() as u32;

            let base = 0x10 + i * 0x10;
            hdr[base..base + 4].copy_from_slice(&fo.to_le_bytes());
            hdr[base + 4..base + 8].copy_from_slice(&mo.to_le_bytes());
            hdr[base + 8..base + 12].copy_from_slice(&sz.to_le_bytes());
            hdr[0x60 + i * 4..0x64 + i * 4].copy_from_slice(&comp.to_le_bytes());
            hdr[0xa0 + i * 0x20..0xc0 + i * 0x20]
                .copy_from_slice(&Sha256::digest(segs_plain[i]));

            body.extend_from_slice(&stored_blobs[i]);
            cur_fo += stored_blobs[i].len();
        }

        let mut out = hdr;
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn decompresses_uncompressed_nso_with_zero_gaps_and_embedded_bnsh() {
        let text = b"TEXT\x00\x01\x02\x03".repeat(16);
        let mut ro = vec![0xAAu8; 64];
        ro[16..24].copy_from_slice(b"BNSH\0\0\0\0");
        let data = b"DATA_PAYLOAD_1234".to_vec();

        let nso = build_synthetic_nso(&text, &ro, &data, 0b000, true);
        let img = decompress_nso_image(&nso, 1024 * 1024).unwrap();

        let ro_mo = 0x1000usize;
        let data_mo = 0x2000usize;
        assert_eq!(img.len(), data_mo + data.len());
        assert_eq!(&img[..text.len()], &text[..]);
        assert!(img[text.len()..ro_mo].iter().all(|&b| b == 0));
        assert_eq!(&img[ro_mo..ro_mo + ro.len()], &ro[..]);
        assert_eq!(&img[ro_mo + 16..ro_mo + 24], b"BNSH\0\0\0\0");
        assert!(img[ro_mo + ro.len()..data_mo].iter().all(|&b| b == 0));
        assert_eq!(&img[data_mo..data_mo + data.len()], &data[..]);
    }

    #[test]
    fn decompresses_lz4_compressed_nso_segments() {
        let text = b"ARM64_INSN_STREAM_".repeat(128);
        let mut ro = vec![0x11u8; 4096];
        ro[512..520].copy_from_slice(b"BNSH\0\0\0\0");
        let data = b"GLOBAL_STATE_".repeat(64);

        let nso = build_synthetic_nso(&text, &ro, &data, 0b111, true);
        let img = decompress_nso_image(&nso, 1024 * 1024).unwrap();

        let ro_mo = 0x1000usize;
        let data_mo = 0x2000usize;
        assert_eq!(&img[..text.len()], &text[..]);
        assert_eq!(&img[ro_mo..ro_mo + ro.len()], &ro[..]);
        assert_eq!(&img[ro_mo + 512..ro_mo + 520], b"BNSH\0\0\0\0");
        assert_eq!(&img[data_mo..data_mo + data.len()], &data[..]);
    }

    #[test]
    fn rejects_bad_magic_truncated_and_zbic() {
        assert!(matches!(
            decompress_nso_image(b"NOPE\x00\x00", 1024),
            Err(ArchiveError::InvalidMagic { format: "NSO0", .. })
        ));
        assert!(matches!(
            decompress_nso_image(&b"NSO0\x00\x00"[..], 1024),
            Err(ArchiveError::TruncatedHeader { format: "NSO0", .. })
        ));

        let mut zbic = build_synthetic_nso(b"ABCD", b"", b"", 0b001, false);
        let flags = u32::from_le_bytes(zbic[0x0c..0x10].try_into().unwrap()) | NSO_ZSTD_FLAG;
        zbic[0x0c..0x10].copy_from_slice(&flags.to_le_bytes());
        assert!(matches!(
            decompress_nso_image(&zbic, 1024 * 1024),
            Err(ArchiveError::UnsupportedCompression { format: "NSO0", .. })
        ));
    }

    #[test]
    fn rejects_overflow_oob_and_over_limit() {
        let base = build_synthetic_nso(b"TEXT", b"RO", b"DATA", 0b000, false);

        // mem_off + decomp_size overflow (text is 4 bytes, so 0xFFFF_FFFE + 4 overflows u32)
        let mut ovf = base.clone();
        ovf[0x14..0x18].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        assert!(matches!(
            decompress_nso_image(&ovf, usize::MAX),
            Err(ArchiveError::IntegerOverflow { format: "NSO0", .. })
        ));

        // file_off + stored_size overflow
        let mut file_ovf = base.clone();
        file_ovf[0x10..0x14].copy_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        assert!(matches!(
            decompress_nso_image(&file_ovf, usize::MAX),
            Err(ArchiveError::IntegerOverflow { format: "NSO0", .. })
        ));

        // file_off + stored_size out of bounds
        let mut oob = base.clone();
        oob[0x10..0x14].copy_from_slice(&(base.len() as u32).to_le_bytes());
        assert!(matches!(
            decompress_nso_image(&oob, 1024 * 1024),
            Err(ArchiveError::OutOfBounds { format: "NSO0", .. })
        ));

        // total_len > max_bytes
        assert!(matches!(
            decompress_nso_image(&base, 0x1000),
            Err(ArchiveError::SizeLimitExceeded { format: "NSO0", .. })
        ));
    }
}
