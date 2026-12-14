// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 igawa6, davdxpx and Peanuts Native contributors
//
// Bounded Read + Seek window and fixed-buffer streaming copy helpers.

use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::error::ArchiveError;

/// Fixed 64 KiB buffer size for streaming copies.
pub const STREAM_BUF_SIZE: usize = 64 * 1024;

/// A bounded `Read + Seek` view over `[base .. base + len)` of an inner reader.
///
/// Prevents reads or seeks outside the declared entry extent without allocating
/// the entry payload in memory.
pub struct BoundedReader<R> {
    inner: R,
    base: u64,
    len: u64,
    pos: u64,
}

impl<R: Read + Seek> BoundedReader<R> {
    /// Creates a new bounded view starting at `base` with length `len`.
    pub fn new(mut inner: R, base: u64, len: u64) -> Result<Self, ArchiveError> {
        if base.checked_add(len).is_none() {
            return Err(ArchiveError::IntegerOverflow {
                format: "BoundedReader",
                detail: format!("base {base:#x} + len {len:#x} overflows u64"),
            });
        }
        inner.seek(SeekFrom::Start(base))?;
        Ok(Self {
            inner,
            base,
            len,
            pos: 0,
        })
    }

    /// Total length of the bounded slice in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Returns `true` if the slice has zero length.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Current read cursor relative to `base`.
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Consumes the wrapper and returns the inner reader.
    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Reads the entire bounded slice into a `Vec<u8>` provided its size does not exceed `max_bytes`.
    pub fn read_to_vec_bounded(&mut self, max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
        if self.len > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "BoundedReader",
                claimed: self.len,
                limit: max_bytes as u64,
            });
        }
        self.seek(SeekFrom::Start(0))?;
        let mut out = vec![0u8; self.len as usize];
        self.read_exact(&mut out)?;
        Ok(out)
    }
}

impl<R: Read + Seek> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..avail])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R: Read + Seek> Seek for BoundedReader<R> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let next: i128 = match style {
            SeekFrom::Start(off) => off as i128,
            SeekFrom::End(off) => self.len as i128 + off as i128,
            SeekFrom::Current(off) => self.pos as i128 + off as i128,
        };
        if next < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }
        let next_u64 = u64::try_from(next)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "seek position overflow"))?;
        let abs = self
            .base
            .checked_add(next_u64.min(self.len))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "absolute seek overflow"))?;
        self.inner.seek(SeekFrom::Start(abs))?;
        self.pos = next_u64;
        Ok(self.pos)
    }
}

/// Reads exactly `buf.len()` bytes from `reader` at `offset`.
pub fn read_exact_at<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    buf: &mut [u8],
) -> Result<(), ArchiveError> {
    reader.seek(SeekFrom::Start(offset))?;
    reader.read_exact(buf)?;
    Ok(())
}

/// Reads a little-endian `u32` at `offset`.
pub fn read_u32_le_at<R: Read + Seek>(reader: &mut R, offset: u64) -> Result<u32, ArchiveError> {
    let mut b = [0u8; 4];
    read_exact_at(reader, offset, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// Streams from `reader` to `writer` using a fixed 64 KiB buffer, enforcing `max_bytes`.
pub fn copy_stream_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_bytes: u64,
) -> Result<u64, ArchiveError> {
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or_else(|| ArchiveError::IntegerOverflow {
                format: "stream copy",
                detail: "byte counter overflow".to_string(),
            })?;
        if total > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "stream copy",
                claimed: total,
                limit: max_bytes,
            });
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(total)
}

/// Validates that an entry name is non-empty, valid UTF-8, and contains no path traversal.
pub fn validate_entry_name(format: &'static str, raw: &[u8]) -> Result<String, ArchiveError> {
    if raw.is_empty() {
        return Err(ArchiveError::InvalidName {
            format,
            detail: "empty entry name".to_string(),
        });
    }
    if raw.contains(&0) || raw.contains(&b'/') || raw.contains(&b'\\') {
        return Err(ArchiveError::InvalidName {
            format,
            detail: "entry name contains NUL or path separator".to_string(),
        });
    }
    if raw == b"." || raw == b".." {
        return Err(ArchiveError::InvalidName {
            format,
            detail: "entry name is '.' or '..'".to_string(),
        });
    }
    let name = std::str::from_utf8(raw).map_err(|_| ArchiveError::InvalidName {
        format,
        detail: "entry name is not valid UTF-8".to_string(),
    })?;
    Ok(name.to_string())
}

/// Computes `stream.seek(SeekFrom::End(0))` cleanly.
pub fn stream_len<S: Seek>(stream: &mut S) -> Result<u64, ArchiveError> {
    Ok(stream.seek(SeekFrom::End(0))?)
}
