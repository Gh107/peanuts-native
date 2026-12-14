// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Yaz0 decompression (slice and O(1)-memory streaming Read decoder) + encoder.
// Algorithms and bounds-checking invariants refactored from Peanuts Native's
// packer/shader_split.py and engine/peanuts/pack_worker/nxyaz0.c (davdxpx, igawa6).

use std::io::{self, Read, Write};

use crate::error::ArchiveError;

/// Nintendo Yaz0 header magic (`"Yaz0"`).
pub const YAZ0_MAGIC: [u8; 4] = *b"Yaz0";

/// Fixed Yaz0 header length in bytes.
pub const YAZ0_HEADER_SIZE: usize = 16;

/// Default maximum allocation cap for in-memory slice decompression (512 MiB).
pub const DEFAULT_MAX_SLICE_SIZE: usize = 512 * 1024 * 1024;

/// Maximum back-reference distance in Yaz0 (`0x1000` = 4 KiB).
const YAZ0_WINDOW_SIZE: usize = 4096;

/// Parsed 16-byte Yaz0 header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yaz0Header {
    pub uncompressed_size: u32,
    pub alignment: u32,
    pub reserved: u32,
}

/// Parses and validates a 16-byte Yaz0 header.
pub fn parse_header(header: &[u8]) -> Result<Yaz0Header, ArchiveError> {
    if header.len() < YAZ0_HEADER_SIZE {
        return Err(ArchiveError::TruncatedHeader {
            format: "Yaz0",
            expected: YAZ0_HEADER_SIZE,
            actual: header.len(),
        });
    }
    if header[0..4] != YAZ0_MAGIC {
        return Err(ArchiveError::InvalidMagic {
            format: "Yaz0",
            found: [header[0], header[1], header[2], header[3]],
        });
    }
    Ok(Yaz0Header {
        uncompressed_size: u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
        alignment: u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
        reserved: u32::from_be_bytes([header[12], header[13], header[14], header[15]]),
    })
}

/// Returns the tight mathematical upper bound on decompressed bytes reachable from `payload_len`
/// compressed bytes after the 16-byte Yaz0 header.
///
/// Each full 25-byte group (1 header byte + 8 max-length 3-byte back-references of `0x111` bytes)
/// produces at most `8 * 273 = 2184` output bytes. Any remainder `rem < 25` has at most `rem - 1`
/// payload bytes, each byte of a 3-byte ref yielding 91 bytes (`273 / 3 = 91`).
#[inline]
pub fn max_reachable_output(payload_len: usize) -> u64 {
    let full_groups = (payload_len / 25) as u64;
    let rem = payload_len % 25;
    let rem_bound = (rem.saturating_sub(1) as u64).saturating_mul(91);
    full_groups
        .saturating_mul(2184)
        .saturating_add(rem_bound)
}

/// Streaming O(1)-memory Yaz0 decompressor implementing [`std::io::Read`].
///
/// Uses a fixed 4 KiB sliding window on the stack/struct and never allocates the full
/// `uncompressed_size` buffer up front, protecting against OOM on multi-GB or malformed claims.
pub struct Yaz0Reader<R> {
    inner: R,
    uncompressed_size: u64,
    total_written: u64,
    window: [u8; YAZ0_WINDOW_SIZE],
    window_pos: usize,
    group_header: u8,
    bits_left: u8,
    pending_dist: usize,
    pending_len: usize,
}

impl<R: Read> Yaz0Reader<R> {
    /// Opens a streaming Yaz0 decoder from `reader`, reading and validating the 16-byte header.
    pub fn new(reader: R) -> Result<Self, ArchiveError> {
        Self::with_max_uncompressed(reader, u32::MAX)
    }

    /// Opens a streaming Yaz0 decoder while enforcing an explicit upper bound on `uncompressed_size`.
    pub fn with_max_uncompressed(mut reader: R, max_bytes: u32) -> Result<Self, ArchiveError> {
        let mut hdr = [0u8; YAZ0_HEADER_SIZE];
        let mut read = 0usize;
        while read < YAZ0_HEADER_SIZE {
            let n = reader.read(&mut hdr[read..])?;
            if n == 0 {
                return Err(ArchiveError::TruncatedHeader {
                    format: "Yaz0",
                    expected: YAZ0_HEADER_SIZE,
                    actual: read,
                });
            }
            read += n;
        }
        let parsed = parse_header(&hdr)?;
        if parsed.uncompressed_size > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "Yaz0",
                claimed: parsed.uncompressed_size as u64,
                limit: max_bytes as u64,
            });
        }
        Ok(Self {
            inner: reader,
            uncompressed_size: parsed.uncompressed_size as u64,
            total_written: 0,
            window: [0u8; YAZ0_WINDOW_SIZE],
            window_pos: 0,
            group_header: 0,
            bits_left: 0,
            pending_dist: 0,
            pending_len: 0,
        })
    }

    /// Declared uncompressed payload size from the Yaz0 header.
    pub fn uncompressed_size(&self) -> u64 {
        self.uncompressed_size
    }

    /// Number of decoded bytes not yet emitted.
    pub fn bytes_remaining(&self) -> u64 {
        self.uncompressed_size.saturating_sub(self.total_written)
    }

    /// Consumes the decoder and returns the underlying reader.
    pub fn into_inner(self) -> R {
        self.inner
    }

    #[inline]
    fn read_byte(&mut self) -> Result<u8, ArchiveError> {
        let mut b = [0u8; 1];
        if self.inner.read(&mut b)? == 0 {
            return Err(ArchiveError::UnexpectedEof {
                format: "Yaz0",
                expected: self.uncompressed_size,
                decoded: self.total_written,
            });
        }
        Ok(b[0])
    }

    #[inline]
    fn emit_byte(&mut self, byte: u8, out: &mut [u8], out_pos: &mut usize) {
        out[*out_pos] = byte;
        *out_pos += 1;
        self.window[self.window_pos] = byte;
        self.window_pos = (self.window_pos + 1) & (YAZ0_WINDOW_SIZE - 1);
        self.total_written += 1;
    }

    /// Core decompression step returning structured [`ArchiveError`].
    pub fn read_chunk(&mut self, out: &mut [u8]) -> Result<usize, ArchiveError> {
        let mut out_pos = 0usize;
        while out_pos < out.len() {
            if self.pending_len > 0 {
                let copy_count = self.pending_len.min(out.len() - out_pos);
                for _ in 0..copy_count {
                    let src_idx = (self.window_pos + YAZ0_WINDOW_SIZE - self.pending_dist)
                        & (YAZ0_WINDOW_SIZE - 1);
                    let byte = self.window[src_idx];
                    self.emit_byte(byte, out, &mut out_pos);
                }
                self.pending_len -= copy_count;
                continue;
            }

            if self.total_written >= self.uncompressed_size {
                break;
            }

            if self.bits_left == 0 {
                self.group_header = self.read_byte()?;
                self.bits_left = 8;
            }

            let is_literal = (self.group_header & 0x80) != 0;
            self.group_header <<= 1;
            self.bits_left -= 1;

            if is_literal {
                let lit = self.read_byte()?;
                self.emit_byte(lit, out, &mut out_pos);
            } else {
                let b1 = self.read_byte()?;
                let b2 = self.read_byte()?;
                let dist = (((b1 & 0x0f) as usize) << 8 | (b2 as usize)) + 1;
                if dist as u64 > self.total_written {
                    return Err(ArchiveError::InvalidBackReference {
                        offset: self.total_written,
                        distance: dist,
                        written: self.total_written,
                    });
                }
                let nibble = (b1 >> 4) as usize;
                let raw_len = if nibble > 0 {
                    nibble + 2
                } else {
                    (self.read_byte()? as usize) + 0x12
                };
                let clamped = (raw_len as u64)
                    .min(self.uncompressed_size - self.total_written) as usize;
                self.pending_dist = dist;
                self.pending_len = clamped;
            }
        }
        Ok(out_pos)
    }
}

impl<R: Read> Read for Yaz0Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(|e| match e {
            ArchiveError::Io(io_err) => io_err,
            other => io::Error::new(io::ErrorKind::InvalidData, other),
        })
    }
}

/// Streams Yaz0 decompression from `reader` directly into `writer` with O(1) memory (~68 KiB).
pub fn decompress_reader<R: Read, W: Write>(
    reader: R,
    writer: &mut W,
) -> Result<u64, ArchiveError> {
    let mut dec = Yaz0Reader::new(reader)?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = dec.read_chunk(&mut buf)?;
        if n == 0 {
            break;
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(dec.total_written)
}

/// Decompresses a Yaz0 slice with the default 512 MiB allocation cap and OOM-DoS guards.
pub fn decompress_slice(data: &[u8]) -> Result<Vec<u8>, ArchiveError> {
    decompress_slice_with_limit(data, DEFAULT_MAX_SLICE_SIZE)
}

/// Decompresses a Yaz0 slice with an explicit maximum output limit `max_bytes`.
pub fn decompress_slice_with_limit(
    data: &[u8],
    max_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    let hdr = parse_header(data)?;
    let n = hdr.uncompressed_size as usize;
    if n > max_bytes {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Yaz0",
            claimed: n as u64,
            limit: max_bytes as u64,
        });
    }
    let payload_len = data.len() - YAZ0_HEADER_SIZE;
    let reachable = max_reachable_output(payload_len);
    if (n as u64) > reachable {
        return Err(ArchiveError::SizeLimitExceeded {
            format: "Yaz0",
            claimed: n as u64,
            limit: reachable,
        });
    }

    let mut out = vec![0u8; n];
    let mut o = 0usize;
    let mut si = YAZ0_HEADER_SIZE;
    let len = data.len();

    while o < n {
        if si >= len {
            return Err(ArchiveError::UnexpectedEof {
                format: "Yaz0",
                expected: n as u64,
                decoded: o as u64,
            });
        }
        let mut h = data[si];
        si += 1;
        for _ in 0..8 {
            if o >= n {
                break;
            }
            if (h & 0x80) != 0 {
                if si >= len {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "Yaz0",
                        expected: n as u64,
                        decoded: o as u64,
                    });
                }
                out[o] = data[si];
                o += 1;
                si += 1;
            } else {
                if len - si < 2 {
                    return Err(ArchiveError::UnexpectedEof {
                        format: "Yaz0",
                        expected: n as u64,
                        decoded: o as u64,
                    });
                }
                let b1 = data[si];
                let b2 = data[si + 1];
                si += 2;
                let dist = (((b1 & 0x0f) as usize) << 8 | (b2 as usize)) + 1;
                let nibble = (b1 >> 4) as usize;
                let mut copy_len = if nibble > 0 {
                    nibble + 2
                } else {
                    if si >= len {
                        return Err(ArchiveError::UnexpectedEof {
                            format: "Yaz0",
                            expected: n as u64,
                            decoded: o as u64,
                        });
                    }
                    let ext = data[si] as usize;
                    si += 1;
                    ext + 0x12
                };
                if dist > o {
                    return Err(ArchiveError::InvalidBackReference {
                        offset: o as u64,
                        distance: dist,
                        written: o as u64,
                    });
                }
                if copy_len > n - o {
                    copy_len = n - o;
                }
                if dist == 1 {
                    let fill = out[o - 1];
                    out[o..o + copy_len].fill(fill);
                    o += copy_len;
                } else if dist >= copy_len {
                    out.copy_within(o - dist..o - dist + copy_len, o);
                    o += copy_len;
                } else {
                    for _ in 0..copy_len {
                        out[o] = out[o - dist];
                        o += 1;
                    }
                }
            }
            h <<= 1;
        }
    }
    Ok(out)
}

/// Compresses `input` into valid Yaz0 format (greedy back-reference encoder for tests & fixtures).
pub fn compress_slice(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(YAZ0_HEADER_SIZE + input.len());
    out.extend_from_slice(&YAZ0_MAGIC);
    out.extend_from_slice(&(input.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0u8; 8]);

    let mut i = 0usize;
    while i < input.len() {
        let head_pos = out.len();
        out.push(0);
        for bit in 0..8 {
            if i >= input.len() {
                break;
            }
            let max_dist = i.min(YAZ0_WINDOW_SIZE);
            let mut best_len = 0usize;
            let mut best_dist = 0usize;
            // Search a bounded recent window for matches >= 3 bytes (prioritizing dist=1 RLE).
            let step_start = 1usize;
            for d in step_start..=max_dist {
                if input[i - d] != input[i] {
                    continue;
                }
                let mut m = 1usize;
                let limit = (input.len() - i).min(0x111);
                while m < limit && input[i - d + m] == input[i + m] {
                    m += 1;
                }
                if m >= 3 && m > best_len {
                    best_len = m;
                    best_dist = d;
                    if m == 0x111 {
                        break;
                    }
                }
            }
            if best_len >= 3 {
                let d = best_dist - 1;
                if best_len >= 0x12 {
                    out.push((d >> 8) as u8);
                    out.push((d & 0xff) as u8);
                    out.push((best_len - 0x12) as u8);
                } else {
                    out.push((((best_len - 2) << 4) | (d >> 8)) as u8);
                    out.push((d & 0xff) as u8);
                }
                i += best_len;
            } else {
                out[head_pos] |= 0x80 >> bit;
                out.push(input[i]);
                i += 1;
            }
        }
    }
    out
}
