// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//
// ReadAt: the one way every layer of a dump is read, a range at an offset, from any number of threads at once, with no position of its own.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, IoSliceMut};
use std::sync::Arc;

/// Bytes read at an offset. A read past the end is an error
pub trait ReadAt: Send + Sync {
    /// The length in bytes
    fn len(&self) -> u64;
    /// Fills `buf` with the bytes at `off`
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()>;
    /// Fills up to three pieces that lie one after the other from `off`
    fn read_pieces(&self, mut off: u64, pieces: &mut [IoSliceMut<'_>]) -> io::Result<()> {
        for p in pieces {
            self.read_at(off, p)?;
            off += p.len() as u64;
        }
        Ok(())
    }
    /// The bytes at `off` decrypted with AES-CTR key `key` and the counter template `tmpl`, where they are held so already (a compressed NCA:
    /// crate::import::ncz). false: they are not, and `buf` is as it was
    fn read_plain(
        &self,
        _key: &[u8; 16],
        _tmpl: &[u8; 16],
        _off: u64,
        _buf: &mut [u8],
    ) -> io::Result<bool> {
        Ok(false)
    }
    /// Where a read that ends at or after `off` can end without splitting what is decoded whole (a compressed block); None: anywhere
    fn unit_end(&self, _off: u64) -> Option<u64> {
        None
    }
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn past_end(off: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("read beyond the end of the file at {off}"),
    )
}

thread_local! {
    static OS_ERROR: Cell<i32> = const { Cell::new(0) };
}

/// The system's error number of this thread's last file read that failed, 0 when the file only ended there. The host asks for EFAULT: a read into a
/// protected page, which it prepares and reads again
#[allow(dead_code)] // the host's
pub fn last_os_error() -> i32 {
    OS_ERROR.get()
}

#[allow(dead_code)] // the host's
pub fn clear_os_error() {
    OS_ERROR.set(0);
}

/// The system's words for an error, without the number std puts after them
pub fn os_text(e: &io::Error) -> String {
    let s = e.to_string();
    match (e.raw_os_error(), s.rfind(" (os error ")) {
        (Some(_), Some(end)) => s[..end].into(),
        _ => s,
    }
}

/// A file, read with pread (no shared position)
pub struct FileAt {
    file: File,
    len: u64,
}

impl FileAt {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        Self::of(File::open(path)?)
    }

    pub fn of(file: File) -> io::Result<Self> {
        let m = file.metadata()?;
        if !m.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self { file, len: m.len() })
    }

    /// The file is read from its start to its end: a larger read-ahead. A game's reads are random, so the host does not say so
    #[allow(dead_code)] // the importer's
    pub fn will_stream(&self) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            unsafe extern "C" {
                fn posix_fadvise(fd: i32, off: i64, len: i64, advice: i32) -> i32;
            }
            const POSIX_FADV_SEQUENTIAL: i32 = 2;
            // SAFETY: a hint about our own descriptor
            unsafe {
                posix_fadvise(self.file.as_raw_fd(), 0, 0, POSIX_FADV_SEQUENTIAL);
            }
        }
    }

    #[allow(dead_code)] // the importer's
    pub fn file(&self) -> &File {
        &self.file
    }

    fn read_some(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        {
            std::os::unix::fs::FileExt::read_at(&self.file, buf, off)
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::FileExt::seek_read(&self.file, buf, off)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
use std::os::fd::AsRawFd;

impl ReadAt for FileAt {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let at = off.wrapping_add(done as u64);
            match self.read_some(at, &mut buf[done..]) {
                Ok(0) => {
                    OS_ERROR.set(0);
                    return Err(past_end(at));
                }
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    OS_ERROR.set(e.raw_os_error().unwrap_or(0));
                    let why = format!("read failed at {at}: {}", os_text(&e));
                    return Err(io::Error::new(e.kind(), why));
                }
            }
        }
        Ok(())
    }

    /// In one system call where the system has preadv: a game's small read begins and ends inside a cipher block, and took up to three
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn read_pieces(&self, mut off: u64, pieces: &mut [IoSliceMut<'_>]) -> io::Result<()> {
        unsafe extern "C" {
            fn preadv(fd: i32, iov: *const IoSliceMut<'_>, n: i32, off: i64) -> isize;
        }
        let want: usize = pieces.iter().map(|p| p.len()).sum();
        loop {
            // SAFETY: an IoSliceMut has the layout of an iovec, and each names a buffer of ours
            let got = unsafe {
                preadv(
                    self.file.as_raw_fd(),
                    pieces.as_ptr(),
                    pieces.len() as i32,
                    off as i64,
                )
            };
            if got == want as isize {
                return Ok(());
            }
            if got >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        // short or failed: piece by piece, which goes on or names the error
        for p in pieces {
            self.read_at(off, p)?;
            off = off.wrapping_add(p.len() as u64);
        }
        Ok(())
    }
}

impl ReadAt for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = off
            .checked_add(buf.len() as u64)
            .filter(|&e| e <= self.len() as u64)
            .ok_or_else(|| past_end(off.max(self.len() as u64)))?;
        buf.copy_from_slice(&self[off as usize..end as usize]);
        Ok(())
    }
}

impl ReadAt for Vec<u8> {
    fn len(&self) -> u64 {
        self.as_slice().len() as u64
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        self.as_slice().read_at(off, buf)
    }
}

impl<R: ReadAt + ?Sized> ReadAt for Arc<R> {
    fn len(&self) -> u64 {
        (**self).len()
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        (**self).read_at(off, buf)
    }
    fn read_pieces(&self, off: u64, pieces: &mut [IoSliceMut<'_>]) -> io::Result<()> {
        (**self).read_pieces(off, pieces)
    }
    fn read_plain(
        &self,
        key: &[u8; 16],
        tmpl: &[u8; 16],
        off: u64,
        buf: &mut [u8],
    ) -> io::Result<bool> {
        (**self).read_plain(key, tmpl, off, buf)
    }
    fn unit_end(&self, off: u64) -> Option<u64> {
        (**self).unit_end(off)
    }
}

/// The range [start, start + len) of another ReadAt
pub struct Sub<R> {
    inner: R,
    start: u64,
    len: u64,
}

impl<R: ReadAt> Sub<R> {
    /// The range, which must lie inside `inner`
    pub fn new(inner: R, start: u64, len: u64) -> io::Result<Self> {
        if start.checked_add(len).is_none_or(|e| e > inner.len()) {
            return Err(past_end(inner.len()));
        }
        Ok(Self { inner, start, len })
    }
}

impl<R: ReadAt> ReadAt for Sub<R> {
    fn len(&self) -> u64 {
        self.len
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<()> {
        if off
            .checked_add(buf.len() as u64)
            .is_none_or(|e| e > self.len)
        {
            return Err(past_end(self.len));
        }
        self.inner.read_at(self.start + off, buf)
    }
}

/// Little-endian fields of a byte slice that is known to hold them
pub(crate) fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
pub(crate) fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
pub(crate) fn u64le(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_files_and_ranges() {
        let data: Vec<u8> = (0..=255u8).collect();
        let mut b = [0u8; 4];
        data.read_at(10, &mut b).unwrap();
        assert_eq!(b, [10, 11, 12, 13]);
        assert!(data.read_at(253, &mut b).is_err(), "past the end");
        let s = Sub::new(Arc::new(data.clone()), 100, 50).unwrap();
        s.read_at(46, &mut b).unwrap();
        assert_eq!(b, [146, 147, 148, 149]);
        assert!(s.read_at(47, &mut b).is_err(), "past the range's end");
        assert!(
            Sub::new(Arc::new(data.clone()), 250, 10).is_err(),
            "a range past its inner end"
        );
        let dir = std::env::temp_dir().join(format!("nx_read_at_{}", std::process::id()));
        std::fs::write(&dir, &data).unwrap();
        let f = FileAt::open(&dir).unwrap();
        assert_eq!(f.len(), 256);
        f.read_at(200, &mut b).unwrap();
        assert_eq!(b, [200, 201, 202, 203]);
        assert!(f.read_at(254, &mut b).is_err());
        drop(f);
        std::fs::remove_file(&dir).unwrap();
    }
}
