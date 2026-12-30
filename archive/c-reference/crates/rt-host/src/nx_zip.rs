// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A firmware .zip's kept members (engine/peanuts/import/nx_zip.h has the scope): where its central directory is, ZIP64 records included, and which of its
//! members are kept. The descriptor and the entries go to a C caller, so both are the C library's. The file is the player's and may be damaged: every offset
//! and length is checked against the file, sums of 64-bit values from it wrap as the C's did, and the read then refuses an offset past the end.
use core::{
    ffi::{c_char, c_int, c_void},
    mem::offset_of,
    ptr, slice,
};

/// The end record without its comment
const END_LEN: usize = 22;
/// The end record is the last thing in the file but for its comment, up to 64 KiB
const TAIL: u64 = 0xFFFF + END_LEN as u64;
/// A 32-bit field that says "see the ZIP64 record"
const ESCAPE: u64 = 0xFFFF_FFFF;

/// `file_size` is the caller's, the rest is written by `find`. `pos` and `seen`: how far `next` is
#[derive(Default)]
struct Dir {
    file_size: u64,
    off: u64,
    size: u64,
    count: u64,
    pos: u64,
    seen: u64,
}

/// nx_zip.h's NxZipEntry
#[repr(C)]
pub struct Entry {
    name: [u8; 256],
    method: u16,
    comp_size: u64,
    size: u64,
    data_off: u64,
}

/// Why a zip is refused; `say` has the texts
#[derive(Clone, Copy, Debug, PartialEq)]
enum Refused {
    /// A read failed, and set its own text; also a file too short for an end record and a ZIP64 record outside the file, which have none
    NoText,
    NoMemory,
    NoEnd,
    NoLocator,
    BadLocator,
    BadRecord,
    DirOutside,
    BadEntry,
    EntryCut,
    NoExtra,
    HeaderOutside,
    NoHeader,
    DataOutside,
    Count,
}

/// The little-endian number of `n` bytes at `off` (0 for bytes that are not there: every caller has checked the length)
fn le(b: &[u8], off: usize, n: usize) -> u64 {
    let bytes = b.iter().skip(off).take(n);
    bytes.rev().fold(0, |v, x| v << 8 | u64::from(*x))
}

impl Dir {
    /// `tail`: the end of the file, as much as an end record with the longest comment takes
    fn find(
        &mut self,
        tail: &[u8],
        read: impl Fn(&mut [u8], u64) -> Result<(), Refused>,
    ) -> Result<(), Refused> {
        // The last signature counts: the comment after the record makes its place variable
        let last = tail.len().checked_sub(END_LEN).ok_or(Refused::NoText)?;
        let (at, end) = (0..=last)
            .rev()
            .filter_map(|i| Some((i, tail.get(i..)?)))
            .find(|(_, t)| t.starts_with(b"PK\x05\x06"))
            .ok_or(Refused::NoEnd)?;
        (self.count, self.size, self.off) = (le(end, 10, 2), le(end, 12, 4), le(end, 16, 4));
        if self.count == 0xFFFF || self.size == ESCAPE || self.off == ESCAPE {
            let end_off = self.file_size.wrapping_sub((tail.len() - at) as u64);
            let mut loc = [0; 20];
            let loc_off = end_off.checked_sub(20).ok_or(Refused::NoLocator)?;
            read(&mut loc, loc_off)?;
            if !loc.starts_with(b"PK\x06\x07") {
                return Err(Refused::BadLocator);
            }
            let rec_off = le(&loc, 8, 8);
            let mut rec = [0; 56];
            if rec_off.wrapping_add(56) > self.file_size {
                return Err(Refused::NoText);
            }
            read(&mut rec, rec_off)?;
            if !rec.starts_with(b"PK\x06\x06") {
                return Err(Refused::BadRecord);
            }
            (self.count, self.size, self.off) = (le(&rec, 32, 8), le(&rec, 40, 8), le(&rec, 48, 8));
        }
        if self.off > self.file_size || self.size > self.file_size - self.off {
            return Err(Refused::DirOutside);
        }
        (self.pos, self.seen) = (0, 0);
        Ok(())
    }

    /// The next kept member of the directory `cd`, or None after its last. Only *.nca names are kept (nx_zip.h): the firmware scan needs nothing else,
    /// and a full firmware zip can hold thousands of files. The others' local headers are not looked at
    fn next(
        &mut self,
        cd: &[u8],
        read: impl Fn(&mut [u8], u64) -> Result<(), Refused>,
    ) -> Result<Option<Entry>, Refused> {
        while let Some(e) = cd.get(self.pos as usize..).filter(|e| e.len() >= 46) {
            if !e.starts_with(b"PK\x01\x02") {
                return Err(Refused::BadEntry);
            }
            let (mut comp_size, mut size) = (le(e, 20, 4), le(e, 24, 4));
            let mut header = le(e, 42, 4);
            let name_end = 46 + le(e, 28, 2) as usize;
            let extra_end = name_end + le(e, 30, 2) as usize;
            let len = extra_end + le(e, 32, 2) as usize; // the comment is last
            if len > e.len() {
                return Err(Refused::EntryCut);
            }
            if size == ESCAPE || comp_size == ESCAPE || header == ESCAPE {
                let extra = e.get(name_end..extra_end).unwrap_or_default();
                let mut field = zip64_field(extra).ok_or(Refused::NoExtra)?;
                // Only the values that were the escape, in this fixed order; one the field is too short for stays the escape
                for v in [&mut size, &mut comp_size, &mut header] {
                    if *v == ESCAPE && field.len() >= 8 {
                        *v = le(field, 0, 8);
                        field = field.get(8..).unwrap_or_default();
                    }
                }
            }
            self.pos += len as u64;
            self.seen += 1;

            let mut kept = [0; 256];
            let name = e.get(46..name_end).unwrap_or_default();
            let nca = name
                .last_chunk()
                .is_some_and(|x: &[u8; 4]| x.eq_ignore_ascii_case(b".nca"));
            if !nca || name.len() >= kept.len() {
                continue; // a name must leave room for its NUL
            }
            if header.wrapping_add(30) > self.file_size {
                return Err(Refused::HeaderOutside);
            }
            let mut local = [0; 30];
            read(&mut local, header)?;
            if !local.starts_with(b"PK\x03\x04") {
                return Err(Refused::NoHeader);
            }
            // The local header's own name and extra lengths: they may differ from the directory's
            let data_off = header.wrapping_add(30 + le(&local, 26, 2) + le(&local, 28, 2));
            if data_off > self.file_size || comp_size > self.file_size - data_off {
                return Err(Refused::DataOutside);
            }
            for (k, n) in kept.iter_mut().zip(name) {
                *k = *n;
            }
            return Ok(Some(Entry {
                name: kept,
                method: le(e, 10, 2) as u16,
                comp_size,
                size,
                data_off,
            }));
        }
        // An end record that says 0 is not held to it
        if self.count != 0 && self.seen != self.count {
            return Err(Refused::Count);
        }
        Ok(None)
    }
}

/// The data of the ZIP64 field (id 1) among an entry's extra fields
fn zip64_field(mut extra: &[u8]) -> Option<&[u8]> {
    while extra.len() >= 4 {
        let end = 4 + le(extra, 2, 2) as usize;
        let field = extra.get(4..end)?;
        if le(extra, 0, 2) == 1 {
            return Some(field);
        }
        extra = extra.get(end..)?;
    }
    None
}

/// nx_zip.h's NxZip
#[repr(C)]
pub struct Zip {
    fd: c_int,
    e: *mut Entry,
    n: c_int,
}
const _: () = assert!(
    size_of::<Entry>() == 288
        && offset_of!(Entry, method) == 256
        && offset_of!(Entry, data_off) == 280
);
const _: () =
    assert!(size_of::<Zip>() == 24 && offset_of!(Zip, e) == 8 && offset_of!(Zip, n) == 16);

/// O_RDONLY (0) with O_CLOEXEC; on Windows what nx_compat.h makes of it, O_BINARY and O_NOINHERIT
#[cfg(any(target_os = "linux", target_os = "android"))]
const OPEN: c_int = 0o2000000;
#[cfg(target_vendor = "apple")]
const OPEN: c_int = 0x0100_0000;
#[cfg(windows)]
const OPEN: c_int = 0x8000 | 0x80;

unsafe extern "C" {
    // nx_nca.c. nx_file_size and nx_pread_all: 0, or -1 with their own text set
    fn nx_err(fmt: *const c_char, ...);
    fn nx_file_size(fd: c_int, path: *const c_char, size: *mut u64) -> c_int;
    fn nx_pread_all(fd: c_int, buf: *mut c_void, n: usize, off: u64) -> c_int;

    #[cfg_attr(windows, link_name = "_open")]
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    #[cfg_attr(windows, link_name = "_close")]
    fn close(fd: c_int) -> c_int;
    #[cfg_attr(target_os = "linux", link_name = "__errno_location")]
    #[cfg_attr(target_os = "android", link_name = "__errno")]
    #[cfg_attr(target_vendor = "apple", link_name = "__error")]
    #[cfg_attr(windows, link_name = "_errno")]
    fn errno() -> *mut c_int;
    fn strerror(e: c_int) -> *const c_char;
    fn malloc(n: usize) -> *mut c_void;
    fn realloc(p: *mut c_void, n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}

fn read_at(fd: c_int, b: &mut [u8], off: u64) -> Result<(), Refused> {
    // SAFETY: the buffer is writable for its length
    match unsafe { nx_pread_all(fd, b.as_mut_ptr().cast(), b.len(), off) } {
        0 => Ok(()),
        _ => Err(Refused::NoText),
    }
}

/// A piece of the file in memory of the C library
struct Piece {
    p: *mut u8,
    n: usize,
}

impl Piece {
    fn read(fd: c_int, n: usize, off: u64) -> Result<Piece, Refused> {
        // SAFETY: malloc takes any size; a size of 0 may give null
        let p = unsafe { malloc(n.max(1)) }.cast::<u8>();
        if p.is_null() {
            return Err(Refused::NoMemory);
        }
        let piece = Piece { p, n };
        // SAFETY: writable for `n` bytes; nx_pread_all has written all of them when it says 0
        match unsafe { nx_pread_all(fd, p.cast(), n, off) } {
            0 => Ok(piece),
            _ => Err(Refused::NoText),
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: read() has filled them
        unsafe { slice::from_raw_parts(self.p, self.n) }
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        // SAFETY: malloc's, freed once
        unsafe { free(self.p.cast()) }
    }
}

impl Zip {
    /// Reads the directory of the open file; `d` has its size and says afterwards how far this came
    fn load(&mut self, d: &mut Dir) -> Result<(), Refused> {
        let fd = self.fd;
        let read = |b: &mut [u8], off: u64| read_at(fd, b, off);
        let want = d.file_size.min(TAIL);
        d.find(
            Piece::read(fd, want as usize, d.file_size - want)?.bytes(),
            read,
        )?;
        let cd = Piece::read(fd, d.size as usize, d.off)?;
        let mut cap = 0;
        while let Some(e) = d.next(cd.bytes(), read)? {
            self.add(&mut cap, e)?;
        }
        Ok(())
    }

    fn add(&mut self, cap: &mut usize, e: Entry) -> Result<(), Refused> {
        let n = self.n as usize;
        if n == *cap {
            let more = if n == 0 { 64 } else { n * 2 };
            // SAFETY: null or realloc's own; on failure the old block stays, and close frees it
            let p = unsafe { realloc(self.e.cast(), more * size_of::<Entry>()) };
            if p.is_null() {
                return Err(Refused::NoMemory);
            }
            (self.e, *cap) = (p.cast(), more);
        }
        // SAFETY: n is below the capacity
        unsafe { self.e.add(n).write(e) };
        self.n += 1;
        Ok(())
    }

    fn close(&mut self) {
        // SAFETY: the zip's own descriptor and entries, given up here
        unsafe {
            if self.fd >= 0 {
                close(self.fd);
            }
            free(self.e.cast());
        }
        (self.fd, self.e, self.n) = (-1, ptr::null_mut(), 0);
    }
}

/// Sets the error text
/// # Safety
/// `path` a C string.
unsafe fn say(why: Refused, path: *const c_char, d: &Dir) {
    let text = match why {
        Refused::NoText => return, // the read has set its text, if there is one
        Refused::NoMemory => c"zip: out of memory",
        Refused::NoEnd => {
            c"zip: no end-of-central-directory record found (not a zip, or truncated)"
        }
        Refused::NoLocator => {
            c"%s: zip64 locator missing before the end-of-central-directory record"
        }
        Refused::BadLocator => c"%s: zip64 sizes but no zip64 end-of-central-directory locator",
        Refused::BadRecord => {
            c"%s: zip64 end-of-central-directory record not where its locator points"
        }
        Refused::DirOutside => c"%s: central directory is outside the file (truncated zip?)",
        Refused::BadEntry => {
            // SAFETY: the arguments the format names
            return unsafe {
                nx_err(
                    c"%s: bad central directory entry at +%llu".as_ptr(),
                    path,
                    d.pos,
                )
            };
        }
        Refused::EntryCut => c"%s: central directory entry runs past its end",
        Refused::NoExtra => c"%s: entry needs a zip64 extra field that is not there",
        Refused::HeaderOutside => c"%s: local header offset out of range",
        Refused::NoHeader => {
            c"%s: local header missing at the offset its central directory entry names"
        }
        Refused::DataOutside => c"%s: entry data runs past the end of the file",
        Refused::Count => {
            // SAFETY: the arguments the format names
            return unsafe {
                nx_err(
                    c"%s: central directory has %llu entries, expected %llu".as_ptr(),
                    path,
                    d.seen,
                    d.count,
                )
            };
        }
    };
    // SAFETY: a format with one %s, or none: an argument left over is ignored
    unsafe { nx_err(text.as_ptr(), path) }
}

/// nx_zip.h
/// # Safety
/// `z` writable, `path` a C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_zip_open(z: *mut Zip, path: *const c_char) -> c_int {
    // SAFETY: the caller's; `z` is written before it is borrowed
    unsafe {
        let fd = open(path, OPEN);
        z.write(Zip {
            fd,
            e: ptr::null_mut(),
            n: 0,
        });
        if fd < 0 {
            nx_err(c"cannot open %s: %s".as_ptr(), path, strerror(*errno()));
            return -1;
        }
        let z = &mut *z;
        let mut d = Dir::default();
        let done = match nx_file_size(fd, path, &mut d.file_size) {
            0 => z.load(&mut d),
            _ => Err(Refused::NoText),
        };
        if let Err(why) = done {
            say(why, path, &d);
            z.close();
            return -1;
        }
        0
    }
}

/// nx_zip.h; a second close does nothing
/// # Safety
/// `z` as nx_zip_open left it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_zip_close(z: *mut Zip) {
    // SAFETY: the caller's
    unsafe { (*z).close() }
}

#[cfg(test)]
mod tests {
    use super::*;

    // nx_nca.c's three, for the link: these tests open no file (tests/old_c/zip.c does)
    #[unsafe(no_mangle)]
    unsafe extern "C" fn nx_err(_: *const c_char, _: ...) {}
    #[unsafe(no_mangle)]
    extern "C" fn nx_file_size(_: c_int, _: *const c_char, _: *mut u64) -> c_int {
        -1
    }
    #[unsafe(no_mangle)]
    extern "C" fn nx_pread_all(_: c_int, _: *mut c_void, _: usize, _: u64) -> c_int {
        -1
    }

    /// A zip with `members` (name, the sizes and the offset are ZIP64 when `wide`), `comment` after its end record
    fn zip(members: &[&str], wide: bool, comment: &[u8]) -> Vec<u8> {
        let (mut file, mut dir) = (Vec::new(), Vec::new());
        for name in members {
            let at = file.len() as u64;
            let len = (name.len() as u16).to_le_bytes();
            file.extend(b"PK\x03\x04");
            file.extend([0; 22]);
            file.extend(len);
            file.extend([3, 0]); // the local extra field is not the directory's
            file.extend(name.bytes());
            file.extend(b"xyzDATA!");
            dir.extend(b"PK\x01\x02");
            dir.extend([0; 16]);
            let extra: &[u64] = if wide { &[5, 5, at] } else { &[] };
            for v in [5, 5] {
                dir.extend(if wide { [0xff; 4] } else { u32::to_le_bytes(v) });
            }
            dir.extend(len);
            dir.extend([if wide { 33 } else { 0 }, 0, 0, 0]);
            dir.extend([0; 8]);
            dir.extend(if wide {
                [0xff; 4]
            } else {
                (at as u32).to_le_bytes()
            });
            dir.extend(name.bytes());
            if wide {
                dir.extend([9, 0, 1, 0, 77]); // a field of another id before it
                dir.extend([1, 0, 24, 0]);
                dir.extend(extra.iter().flat_map(|v| v.to_le_bytes()));
            }
        }
        let (off, size, n) = (file.len() as u64, dir.len() as u64, members.len() as u64);
        file.extend(dir);
        if wide {
            let rec = file.len() as u64;
            file.extend(b"PK\x06\x06");
            file.extend([0; 28]);
            file.extend([n, size, off].iter().flat_map(|v| v.to_le_bytes()));
            file.extend(b"PK\x06\x07\0\0\0\0");
            file.extend(rec.to_le_bytes());
            file.extend([0; 4]);
        }
        file.extend(b"PK\x05\x06\0\0\0\0\0\0");
        if wide {
            file.extend([0xff; 10]);
        } else {
            file.extend((n as u16).to_le_bytes());
            file.extend((size as u32).to_le_bytes());
            file.extend((off as u32).to_le_bytes());
        }
        file.extend((comment.len() as u16).to_le_bytes());
        file.extend(comment);
        file
    }

    fn list(file: &[u8]) -> Result<Vec<(String, u64)>, Refused> {
        let read = |b: &mut [u8], off: u64| {
            let from = usize::try_from(off).ok().and_then(|o| file.get(o..));
            let from = from.and_then(|f| f.get(..b.len()));
            b.copy_from_slice(from.ok_or(Refused::NoText)?);
            Ok(())
        };
        // Garbage where find must write
        let mut d = Dir {
            file_size: file.len() as u64,
            off: 1,
            size: 2,
            count: 3,
            pos: 4,
            seen: 5,
        };
        d.find(&file[file.len().saturating_sub(TAIL as usize)..], read)?;
        let cd = &file[d.off as usize..][..d.size as usize];
        let mut out = Vec::new();
        while let Some(e) = d.next(cd, read)? {
            assert_eq!((e.method, e.comp_size, e.size), (0, 5, 5));
            let at = e.data_off as usize;
            assert_eq!(&file[at..at + 5], b"DATA!");
            let name = e.name.split(|b| *b == 0).next().unwrap();
            out.push((String::from_utf8(name.to_vec()).unwrap(), e.data_off));
        }
        Ok(out)
    }

    fn names(file: &[u8]) -> Vec<String> {
        list(file).unwrap().into_iter().map(|e| e.0).collect()
    }

    #[test]
    fn keeps_the_nca_members() {
        let (fits, too_long) = ("n".repeat(251) + ".nca", "n".repeat(252) + ".nca");
        let members = ["notes.txt", "a/b.nca", ".NcA", "nca", &fits, &too_long];
        for wide in [false, true] {
            for comment in [&b""[..], b"hello", &[7; 0xFFFF]] {
                assert_eq!(
                    names(&zip(&members, wide, comment)),
                    ["a/b.nca", ".NcA", &fits]
                );
            }
        }
        assert!(names(&zip(&[], false, b"")).is_empty());
    }

    #[test]
    fn the_last_end_record_counts() {
        let inner = zip(&["a.nca"], false, b"");
        let end = inner[inner.len() - END_LEN..].to_vec();
        // A whole record in the comment is taken for the zip's own; a signature with no room for a record is not
        assert_eq!(names(&zip(&["a.nca"], false, &end)), ["a.nca"]);
        assert_eq!(names(&zip(&["a.nca"], false, b"PK\x05\x06")), ["a.nca"]);
        assert_eq!(
            list(&zip(
                &["b.nca"],
                false,
                &[&b"PK\x05\x06"[..], &[1; 18]].concat()
            )),
            Err(Refused::DirOutside)
        );
    }

    #[test]
    fn refuses_what_does_not_fit() {
        let (small, wide) = (zip(&["a.nca"], false, b""), zip(&["a.nca"], true, b""));
        // 43 bytes of the member, its directory entry of 51 (wide: 84), then the ZIP64 record (56), its locator (20) and the end record
        let (dir, rec, loc, end) = (43, 43 + 84, 43 + 84 + 56, 43 + 84 + 76);
        let far = &(u64::MAX - 10).to_le_bytes()[..];
        for (file, at, bytes, why) in [
            (&small, 0, &b"X"[..], Refused::NoHeader),
            (&small, 26, b"\xff\xff", Refused::DataOutside),
            (&small, dir, b"X", Refused::BadEntry),
            (&small, dir + 28, b"\x06", Refused::EntryCut),
            (
                &small,
                dir + 42,
                b"\xff\xff\xff\x00",
                Refused::HeaderOutside,
            ),
            (&small, dir + 42, b"\xff\xff\xff\xff", Refused::NoExtra),
            (&small, dir + 51, b"X", Refused::NoEnd),
            (&small, dir + 51 + 10, b"\x02", Refused::Count),
            (&small, dir + 51 + 12, b"\xff\xff", Refused::DirOutside),
            (&small, dir + 51 + 10, b"\xff\xff", Refused::BadLocator),
            (&wide, loc, b"X", Refused::BadLocator),
            (&wide, loc + 8, b"\xff\xff", Refused::NoText),
            (&wide, loc + 8, far, Refused::NoText),
            (&wide, rec, b"X", Refused::BadRecord),
            (&wide, rec + 48, far, Refused::DirOutside),
            (&wide, rec + 40, far, Refused::DirOutside),
            (&wide, dir + 51 + 5 + 4 + 16, far, Refused::NoText),
            (&wide, dir + 51 + 5 + 4 + 8, far, Refused::DataOutside),
        ] {
            let mut bad = file.to_vec();
            bad[at..at + bytes.len()].copy_from_slice(bytes);
            assert_eq!(list(&bad), Err(why), "{bytes:?} at {at}");
        }
        // A record or a header that ends with the file is still read, one byte on is not
        for (last, rec_why, header_why) in [
            (0, Refused::BadRecord, Refused::NoHeader),
            (1, Refused::NoText, Refused::HeaderOutside),
        ] {
            let mut bad = wide.clone();
            let off = (wide.len() - 56 + last) as u64;
            bad[loc + 8..loc + 16].copy_from_slice(&off.to_le_bytes());
            assert_eq!(list(&bad), Err(rec_why));
            let mut bad = small.clone();
            bad[dir + 42] = (small.len() - 30 + last) as u8;
            assert_eq!(list(&bad), Err(header_why));
        }
        assert_eq!(&wide[end..end + 4], b"PK\x05\x06");
        assert_eq!(list(&wide[end..]), Err(Refused::NoLocator));
        assert_eq!(list(&small[..21]), Err(Refused::NoText));
        assert_eq!(list(&[]), Err(Refused::NoText));
        for n in END_LEN..small.len() {
            assert_eq!(list(&small[..n]), Err(Refused::NoEnd));
        }
    }

    #[test]
    fn zip64_field_too_short_leaves_the_escape() {
        let mut file = zip(&["a.nca"], true, b"");
        // Three values become two and a field of 4 bytes: the header offset stays 0xFFFFFFFF
        file[43 + 51 + 5 + 2] = 16;
        file[43 + 51 + 5 + 4 + 16..][..4].copy_from_slice(&[9, 0, 4, 0]);
        assert_eq!(list(&file), Err(Refused::HeaderOutside));
    }
}
