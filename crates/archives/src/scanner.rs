// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// Unified ReadAt + BoundedReader streaming cursor adapters with checked arithmetic.

use std::io::{self, Read, Seek, SeekFrom};

use crate::error::ArchiveError;
use crate::nx::read_at::{ReadAt, Sub};

/// Validates that `off + len` does not overflow and fits within `total`.
/// Returns `off + len`.
#[inline]
pub fn checked_sub_range(
    format: &'static str,
    total: u64,
    off: u64,
    len: u64,
) -> Result<u64, ArchiveError> {
    let end = off.checked_add(len).ok_or_else(|| ArchiveError::IntegerOverflow {
        format,
        detail: format!("offset {off:#x} + length {len:#x} overflows u64"),
    })?;
    if end > total {
        return Err(ArchiveError::OutOfBounds {
            format,
            detail: format!("range {off:#x}..{end:#x} exceeds total size {total:#x}"),
        });
    }
    Ok(end)
}

/// Reads `len` bytes from `offset` of a `Read + Seek` reader, enforcing `max_bytes`.
pub fn read_bounded_vec<R: Read + Seek + ?Sized>(
    reader: &mut R,
    format: &'static str,
    offset: u64,
    len: u64,
    max_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if len > max_bytes as u64 {
        return Err(ArchiveError::SizeLimitExceeded {
            format,
            claimed: len,
            limit: max_bytes as u64,
        });
    }
    reader.seek(SeekFrom::Start(offset))?;
    let mut out = Vec::new();
    let cap = len as usize;
    out.try_reserve_exact(cap).map_err(|_| ArchiveError::SizeLimitExceeded {
        format,
        claimed: len,
        limit: max_bytes as u64,
    })?;
    out.resize(cap, 0);
    reader.read_exact(&mut out)?;
    Ok(out)
}

/// Extension helpers over positionless, thread-safe [`ReadAt`] sources.
pub trait ReadAtExt: ReadAt {
    /// Reads `len` bytes starting at `off`, enforcing `max_bytes` and checked bounds.
    fn read_vec_at(
        &self,
        off: u64,
        len: usize,
        max_bytes: usize,
        format: &'static str,
    ) -> Result<Vec<u8>, ArchiveError> {
        if len > max_bytes {
            return Err(ArchiveError::SizeLimitExceeded {
                format,
                claimed: len as u64,
                limit: max_bytes as u64,
            });
        }
        checked_sub_range(format, self.len(), off, len as u64)?;
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| ArchiveError::SizeLimitExceeded {
            format,
            claimed: len as u64,
            limit: max_bytes as u64,
        })?;
        out.resize(len, 0);
        self.read_at(off, &mut out)?;
        Ok(out)
    }

    /// Reads up to `max_len` bytes from offset `0`.
    fn read_head(&self, max_len: usize) -> Result<Vec<u8>, ArchiveError> {
        let n = self.len().min(max_len as u64) as usize;
        let mut out = vec![0u8; n];
        if n > 0 {
            self.read_at(0, &mut out)?;
        }
        Ok(out)
    }

    /// Reads a little-endian `u16` at `off`.
    fn read_u16_le_at(&self, off: u64) -> Result<u16, ArchiveError> {
        let mut b = [0u8; 2];
        self.read_at(off, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    /// Reads a little-endian `u32` at `off`.
    fn read_u32_le_at(&self, off: u64) -> Result<u32, ArchiveError> {
        let mut b = [0u8; 4];
        self.read_at(off, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    /// Reads a little-endian `u64` at `off`.
    fn read_u64_le_at(&self, off: u64) -> Result<u64, ArchiveError> {
        let mut b = [0u8; 8];
        self.read_at(off, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    /// Reads a big-endian `u32` at `off`.
    fn read_u32_be_at(&self, off: u64) -> Result<u32, ArchiveError> {
        let mut b = [0u8; 4];
        self.read_at(off, &mut b)?;
        Ok(u32::from_be_bytes(b))
    }

    /// Reads a big-endian `u64` at `off`.
    fn read_u64_be_at(&self, off: u64) -> Result<u64, ArchiveError> {
        let mut b = [0u8; 8];
        self.read_at(off, &mut b)?;
        Ok(u64::from_be_bytes(b))
    }

    /// Wraps `[start, start + len)` as a checked [`Sub`] view.
    fn sub_range(self, start: u64, len: u64) -> Result<Sub<Self>, ArchiveError>
    where
        Self: Sized,
    {
        Ok(Sub::new(self, start, len)?)
    }

    /// Creates a seekable bounded [`ArchiveCursor`] over `[base, base + len)`.
    fn cursor(&self, base: u64, len: u64) -> Result<ArchiveCursor<&Self>, ArchiveError>
    where
        Self: Sized,
    {
        ArchiveCursor::new(self, base, len)
    }
}

impl<R: ReadAt + ?Sized> ReadAt for &R {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        (**self).read_at(off, buf)
    }
}

impl<R: ReadAt + ?Sized> ReadAtExt for R {}

/// Seekable bounded `Read + Seek` adapter over `[base .. base + len)` of a [`ReadAt`] reader.
///
/// Allocates zero heap memory for the underlying file and performs checked arithmetic on every
/// read and seek.
pub struct ArchiveCursor<R> {
    inner: R,
    base: u64,
    len: u64,
    pos: u64,
}

impl<R: ReadAt> ArchiveCursor<R> {
    /// Creates a bounded cursor over `[base, base + len)` of `inner`.
    pub fn new(inner: R, base: u64, len: u64) -> Result<Self, ArchiveError> {
        checked_sub_range("ArchiveCursor", inner.len(), base, len)?;
        Ok(Self {
            inner,
            base,
            len,
            pos: 0,
        })
    }

    /// Creates a bounded cursor spanning the entire `inner` reader.
    pub fn full(inner: R) -> Self {
        let len = inner.len();
        Self {
            inner,
            base: 0,
            len,
            pos: 0,
        }
    }

    /// Total length of the bounded window in bytes.
    #[inline]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Returns `true` if the window has zero length.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Current read position relative to `base`.
    #[inline]
    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Consumes the cursor and returns the inner `ReadAt` reader.
    #[inline]
    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Reads the entire bounded window into a `Vec<u8>` if `len <= max_bytes`.
    pub fn read_to_vec_bounded(&mut self, max_bytes: usize) -> Result<Vec<u8>, ArchiveError> {
        if self.len > max_bytes as u64 {
            return Err(ArchiveError::SizeLimitExceeded {
                format: "ArchiveCursor",
                claimed: self.len,
                limit: max_bytes as u64,
            });
        }
        let mut out = Vec::new();
        let cap = self.len as usize;
        out.try_reserve_exact(cap).map_err(|_| ArchiveError::SizeLimitExceeded {
            format: "ArchiveCursor",
            claimed: self.len,
            limit: max_bytes as u64,
        })?;
        out.resize(cap, 0);
        if cap > 0 {
            self.inner.read_at(self.base, &mut out)?;
        }
        self.pos = self.len;
        Ok(out)
    }
}

impl<R: ReadAt> Read for ArchiveCursor<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let avail = (self.len - self.pos).min(buf.len() as u64) as usize;
        let abs = self
            .base
            .checked_add(self.pos)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "cursor offset overflow"))?;
        self.inner.read_at(abs, &mut buf[..avail])?;
        self.pos += avail as u64;
        Ok(avail)
    }
}

impl<R: ReadAt> Seek for ArchiveCursor<R> {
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
        let _ = self
            .base
            .checked_add(next_u64.min(self.len))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "absolute seek overflow"))?;
        self.pos = next_u64;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn cursor_reads_and_seeks_within_window() {
        let data: Arc<Vec<u8>> = Arc::new((0..=255u8).collect());
        let mut cur = ArchiveCursor::new(Arc::clone(&data), 100, 16).unwrap();
        assert_eq!(cur.len(), 16);
        assert!(!cur.is_empty());

        let mut buf = [0u8; 4];
        cur.read_exact(&mut buf).unwrap();
        assert_eq!(buf, [100, 101, 102, 103]);

        assert_eq!(cur.seek(SeekFrom::End(-4)).unwrap(), 12);
        cur.read_exact(&mut buf).unwrap();
        assert_eq!(buf, [112, 113, 114, 115]);

        // Past end returns 0 bytes rather than reading outside window.
        assert_eq!(cur.read(&mut buf).unwrap(), 0);
        // Negative seek rejected.
        assert!(cur.seek(SeekFrom::Current(-100)).is_err());
        // Read beyond window at creation rejected.
        assert!(ArchiveCursor::new(Arc::clone(&data), 250, 10).is_err());
        // Overflow rejected.
        assert!(ArchiveCursor::new(data, u64::MAX - 4, 8).is_err());
    }

    #[test]
    fn read_at_ext_helpers_and_limits() {
        let mut data = Vec::new();
        data.extend_from_slice(&0x1234u16.to_le_bytes());
        data.extend_from_slice(&0x0102_0304u32.to_le_bytes());
        data.extend_from_slice(&0x0102_0304u32.to_be_bytes());
        data.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        data.extend_from_slice(&0x0102_0304_0506_0708u64.to_be_bytes());

        assert_eq!(data.read_u16_le_at(0).unwrap(), 0x1234);
        assert_eq!(data.read_u32_le_at(2).unwrap(), 0x0102_0304);
        assert_eq!(data.read_u32_be_at(6).unwrap(), 0x0102_0304);
        assert_eq!(data.read_u64_le_at(10).unwrap(), 0x0102_0304_0506_0708);
        assert_eq!(data.read_u64_be_at(18).unwrap(), 0x0102_0304_0506_0708);
        assert_eq!(data.read_head(6).unwrap(), &data[..6]);
        assert_eq!(data.read_vec_at(2, 4, 4, "test").unwrap(), &data[2..6]);
        assert!(matches!(
            data.read_vec_at(0, 8, 4, "test"),
            Err(ArchiveError::SizeLimitExceeded { .. })
        ));
    }
}
