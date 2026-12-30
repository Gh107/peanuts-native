// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Pure-Rust bounded LZ4 raw block decompressor and compressor (for test fixtures and parity).
// Zero external dependencies; enforces the theoretical 255x LZ4 expansion bound.

use crate::error::ArchiveError;

/// Maximum theoretical expansion ratio of an LZ4 block (matches `uepak.py:LZ4_RATIO`).
pub const LZ4_MAX_RATIO: u64 = 255;

const MIN_MATCH: usize = 4;
const LAST_LITERALS: usize = 5;
const MF_LIMIT: usize = 12;
const MAX_OFFSET: usize = 65535;
const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;

#[path = "lz4_raw.rs"]
pub(crate) mod lz4_raw;

/// Decompresses a raw LZ4 block into `dst` (which is cleared first), verifying exact `uncompressed_size`.
pub fn decompress_lz4_block_into(
    src: &[u8],
    dst: &mut Vec<u8>,
    uncompressed_size: usize,
    max_output_bytes: usize,
) -> Result<(), ArchiveError> {
    if uncompressed_size > max_output_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "LZ4",
            claimed: uncompressed_size as u64,
            limit: max_output_bytes as u64,
        });
    }

    let ratio_limit = (src.len() as u64).saturating_mul(LZ4_MAX_RATIO);
    if (uncompressed_size as u64) > ratio_limit {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "LZ4",
            claimed: uncompressed_size as u64,
            limit: ratio_limit,
        });
    }

    if src.is_empty() {
        return Err(ArchiveError::CorruptData {
            format: "LZ4",
            detail: "empty LZ4 block input".to_string(),
        });
    }

    dst.clear();
    dst.reserve(uncompressed_size);
    let decoded = lz4_raw::decode(src, &mut dst.spare_capacity_mut()[..uncompressed_size])
        .map_err(|e| match e {
            lz4_raw::Error::Truncated(missing) => ArchiveError::UnexpectedEof {
                format: "LZ4",
                expected: (src.len() as u64).saturating_add(missing as u64),
                decoded: src.len() as u64,
            },
            lz4_raw::Error::Overflow => ArchiveError::IntegerOverflow {
                format: "LZ4",
                detail: "LZ4 sequence length overflow".into(),
            },
            lz4_raw::Error::Invalid(detail) => ArchiveError::CorruptData {
                format: "LZ4",
                detail: detail.into(),
            },
        })?;
    // SAFETY: decode initializes the entire returned prefix within the reserved capacity.
    unsafe { dst.set_len(decoded) };

    if dst.len() != uncompressed_size {
        return Err(ArchiveError::UnexpectedEof {
            format: "LZ4",
            expected: uncompressed_size as u64,
            decoded: dst.len() as u64,
        });
    }

    Ok(())
}

/// Decompresses a raw LZ4 block into a newly allocated `Vec<u8>`.
pub fn decompress_lz4_block(
    src: &[u8],
    uncompressed_size: usize,
    max_output_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    let mut out = Vec::new();
    decompress_lz4_block_into(src, &mut out, uncompressed_size, max_output_bytes)?;
    Ok(out)
}

/// Decompresses a raw LZ4 block when only an upper bound (`max_output_bytes`) is known,
/// returning the actual decoded bytes (matching `lz4.block.decompress(..., uncompressed_size=cap)`).
pub fn decompress_lz4_block_max(
    src: &[u8],
    max_output_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if src.is_empty() {
        return Err(ArchiveError::CorruptData {
            format: "LZ4",
            detail: "empty LZ4 block input".to_string(),
        });
    }
    let ratio_cap = (src.len() as u64)
        .saturating_mul(LZ4_MAX_RATIO)
        .min(max_output_bytes as u64) as usize;
    let mut dst = Vec::new();
    dst.try_reserve_exact(ratio_cap)
        .map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "LZ4",
            claimed: ratio_cap as u64,
            limit: max_output_bytes as u64,
        })?;
    let decoded = lz4_raw::decode(src, &mut dst.spare_capacity_mut()[..ratio_cap]).map_err(
        |e| match e {
            lz4_raw::Error::Truncated(missing) => ArchiveError::UnexpectedEof {
                format: "LZ4",
                expected: (src.len() as u64).saturating_add(missing as u64),
                decoded: src.len() as u64,
            },
            lz4_raw::Error::Overflow => ArchiveError::IntegerOverflow {
                format: "LZ4",
                detail: "LZ4 sequence length overflow".into(),
            },
            lz4_raw::Error::Invalid(detail) => ArchiveError::CorruptData {
                format: "LZ4",
                detail: detail.into(),
            },
        },
    )?;
    // SAFETY: decode initializes the entire returned prefix within the reserved capacity.
    unsafe { dst.set_len(decoded) };
    Ok(dst)
}

#[inline]
fn hash4(src: &[u8], pos: usize) -> usize {
    let v = u32::from_le_bytes(src[pos..pos + 4].try_into().unwrap());
    ((v.wrapping_mul(2654435761)) >> (32 - HASH_BITS)) as usize
}

fn write_lz4_len(out: &mut Vec<u8>, mut extra: usize) {
    while extra >= 255 {
        out.push(255);
        extra -= 255;
    }
    out.push(extra as u8);
}

/// Compresses `src` into a valid raw LZ4 block (compatible with `lz4.block.compress(..., store_size=False)`).
pub fn compress_lz4_block(src: &[u8]) -> Vec<u8> {
    let n = src.len();
    if n == 0 {
        return vec![0x00];
    }

    let mut out = Vec::with_capacity(n + (n / 255) + 16);
    if n < MF_LIMIT {
        let token = (n.min(15) as u8) << 4;
        out.push(token);
        if n >= 15 {
            write_lz4_len(&mut out, n - 15);
        }
        out.extend_from_slice(src);
        return out;
    }

    let mut table = [u32::MAX; HASH_SIZE];
    let mut anchor = 0usize;
    let mut ip = 0usize;
    let limit = n - MF_LIMIT;
    let match_limit = n - LAST_LITERALS;

    while ip <= limit {
        let h = hash4(src, ip);
        let cand = table[h];
        table[h] = ip as u32;

        if cand != u32::MAX {
            let cand_pos = cand as usize;
            let offset = ip - cand_pos;
            if offset > 0 && offset <= MAX_OFFSET && src[cand_pos..cand_pos + 4] == src[ip..ip + 4]
            {
                let mut mlen = MIN_MATCH;
                while ip + mlen < match_limit && src[cand_pos + mlen] == src[ip + mlen] {
                    mlen += 1;
                }

                let lit_len = ip - anchor;
                let extra_match = mlen - MIN_MATCH;
                let token = ((lit_len.min(15) as u8) << 4) | (extra_match.min(15) as u8);
                out.push(token);
                if lit_len >= 15 {
                    write_lz4_len(&mut out, lit_len - 15);
                }
                out.extend_from_slice(&src[anchor..ip]);
                out.extend_from_slice(&(offset as u16).to_le_bytes());
                if extra_match >= 15 {
                    write_lz4_len(&mut out, extra_match - 15);
                }

                ip += mlen;
                anchor = ip;
                if ip <= limit {
                    let prev_h = hash4(src, ip - 2);
                    table[prev_h] = (ip - 2) as u32;
                }
                continue;
            }
        }
        ip += 1;
    }

    let last_lit = n - anchor;
    let token = (last_lit.min(15) as u8) << 4;
    out.push(token);
    if last_lit >= 15 {
        write_lz4_len(&mut out, last_lit - 15);
    }
    out.extend_from_slice(&src[anchor..n]);
    out
}
