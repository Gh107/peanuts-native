// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! A firmware .zip's central directory (engine/peanuts/import/nx_zip.c, which owns the file, the memory and the error texts): where it is, ZIP64 records
//! included, and which of its members are kept. The file is the player's and may be damaged: every offset and length is checked against the file, sums of
//! 64-bit values from it wrap as the C's did, and the read then refuses an offset past the end.
use core::{ffi::c_int, slice};

/// The end record without its comment
const END_LEN: usize = 22;
/// A 32-bit field that says "see the ZIP64 record"
const ESCAPE: u64 = 0xFFFF_FFFF;

/// nx_zip.c's ZipDir; `file_size` is the caller's, the rest is written by nx_zip_find_dir. `pos` and `seen`: how far nx_zip_next is
#[repr(C)]
pub struct Dir {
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

/// Why a zip is refused: nx_zip.c has the same numbers (ZIP_NO_TEXT, ...) and the texts
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// A read failed, and set its own text; also a file too short for an end record and a ZIP64 record outside the file, which have none
    NoText = -1,
    NoEnd = -2,
    NoLocator = -3,
    BadLocator = -4,
    BadRecord = -5,
    DirOutside = -6,
    BadEntry = -7,
    EntryCut = -8,
    NoExtra = -9,
    HeaderOutside = -10,
    NoHeader = -11,
    DataOutside = -12,
    Count = -13,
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

/// nx_pread_all: `n` bytes at an offset, 0 if all were read
type ReadAt = unsafe extern "C" fn(fd: c_int, buf: *mut u8, n: usize, off: u64) -> c_int;

fn reader(fd: c_int, read: ReadAt) -> impl Fn(&mut [u8], u64) -> Result<(), Refused> {
    // SAFETY: the buffer is writable for its length
    move |b, off| match unsafe { read(fd, b.as_mut_ptr(), b.len(), off) } {
        0 => Ok(()),
        _ => Err(Refused::NoText),
    }
}

/// Finds the central directory: `d`'s `off`, `size` (inside the file) and `count`. 0, or a `Refused`
/// # Safety
/// `d` valid with `file_size` set; `tail` the last `n` bytes of the file, readable; `read` as `ReadAt` says, for `fd`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_zip_find_dir(
    d: *mut Dir,
    tail: *const u8,
    n: usize,
    fd: c_int,
    read: ReadAt,
) -> c_int {
    // SAFETY: the caller's
    let (d, tail) = unsafe { (&mut *d, slice::from_raw_parts(tail, n)) };
    match d.find(tail, reader(fd, read)) {
        Ok(()) => 0,
        Err(e) => e as c_int,
    }
}

/// The next kept member: 1 with `out` written, 0 after the last, or a `Refused`
/// # Safety
/// `d` set up by nx_zip_find_dir; `cd` readable for `d`'s `size` bytes (never null); `out` writable; `read` and `fd` as there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nx_zip_next(
    d: *mut Dir,
    cd: *const u8,
    fd: c_int,
    read: ReadAt,
    out: *mut Entry,
) -> c_int {
    // SAFETY: the caller's
    let (d, cd) = unsafe { (&mut *d, slice::from_raw_parts(cd, (*d).size as usize)) };
    match d.next(cd, reader(fd, read)) {
        Ok(Some(e)) => {
            // SAFETY: the caller's
            unsafe { out.write(e) };
            1
        }
        Ok(None) => 0,
        Err(e) => e as c_int,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        d.find(&file[file.len().saturating_sub(0xFFFF + END_LEN)..], read)?;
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
