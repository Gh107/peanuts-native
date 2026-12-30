// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Just enough of the ZIP format for a firmware .zip made of flat *.nca files (Nintendo's own distribution layout, stored or deflated): the central directory
//! and the local headers, with ZIP64 records, which some tools write out of habit. No split archives, no encryption; a member's method is given as it is.
//! The file is the player's and may be damaged: every offset and length is checked against the file.

use crate::nx::read_at::ReadAt;
use crate::nx::{Result, nx_err};

/// The end record without its comment
const END_LEN: usize = 22;
/// The end record is the last thing in the file but for its comment, up to 64 KiB
const TAIL: u64 = 0xFFFF + END_LEN as u64;
/// A 32-bit field that says "see the ZIP64 record"
const ESCAPE: u64 = 0xFFFF_FFFF;

#[derive(Debug, PartialEq)]
pub struct Member {
    /// 0 stored, 8 deflate, anything else is not read here
    pub method: u16,
    /// Bytes in the zip (= `size` for a stored one)
    pub packed: u64,
    pub size: u64,
    /// Where its data begins in the zip
    pub off: u64,
}

/// The little-endian number of `n` bytes at `off` (0 for bytes that are not there: every caller has checked the length)
fn le(b: &[u8], off: usize, n: usize) -> u64 {
    let bytes = b.iter().skip(off).take(n);
    bytes.rev().fold(0, |v, x| v << 8 | u64::from(*x))
}

/// The zip's members whose name ends in ".nca", letter case aside: a full firmware can hold thousands of other files, and their local headers are not
/// looked at
pub fn ncas(f: &dyn ReadAt, path: &str) -> Result<Vec<Member>> {
    let size = f.len();
    let (off, len, count) = directory(f, path)?;
    let mut cd = vec![0u8; len as usize];
    f.read_at(off, &mut cd)?;
    let (mut pos, mut seen, mut out) = (0usize, 0u64, Vec::new());
    while let Some(e) = cd.get(pos..).filter(|e| e.len() >= 46) {
        if !e.starts_with(b"PK\x01\x02") {
            return Err(nx_err!("{path}: bad central directory entry at +{pos}"));
        }
        let (mut packed, mut whole, mut header) = (le(e, 20, 4), le(e, 24, 4), le(e, 42, 4));
        let name_end = 46 + le(e, 28, 2) as usize;
        let extra_end = name_end + le(e, 30, 2) as usize;
        let len = extra_end + le(e, 32, 2) as usize; // the comment is last
        if len > e.len() {
            return Err(nx_err!("{path}: central directory entry runs past its end"));
        }
        if whole == ESCAPE || packed == ESCAPE || header == ESCAPE {
            let mut field = zip64_field(&e[name_end..extra_end]).ok_or_else(|| {
                nx_err!("{path}: entry needs a zip64 extra field that is not there")
            })?;
            // Only the values that were the escape, in this fixed order; one the field is too short for stays the escape
            for v in [&mut whole, &mut packed, &mut header] {
                if *v == ESCAPE && field.len() >= 8 {
                    *v = le(field, 0, 8);
                    field = &field[8..];
                }
            }
        }
        pos += len;
        seen += 1;
        let name = &e[46..name_end];
        let nca = name
            .last_chunk::<4>()
            .is_some_and(|x| x.eq_ignore_ascii_case(b".nca"));
        if !nca || name.len() >= 256 {
            continue;
        }
        if header.checked_add(30).is_none_or(|end| end > size) {
            return Err(nx_err!("{path}: local header offset out of range"));
        }
        let mut local = [0u8; 30];
        f.read_at(header, &mut local)?;
        if !local.starts_with(b"PK\x03\x04") {
            return Err(nx_err!(
                "{path}: local header missing at the offset its central directory entry names"
            ));
        }
        // The local header's own name and extra lengths: they may differ from the directory's
        let off = header + 30 + le(&local, 26, 2) + le(&local, 28, 2);
        if off > size || packed > size - off {
            return Err(nx_err!("{path}: entry data runs past the end of the file"));
        }
        out.push(Member {
            method: le(e, 10, 2) as u16,
            packed,
            size: whole,
            off,
        });
    }
    // An end record that says 0 is not held to it
    if count != 0 && seen != count {
        return Err(nx_err!(
            "{path}: central directory has {seen} entries, expected {count}"
        ));
    }
    Ok(out)
}

/// Where the central directory lies, its size and how many entries it is said to have
fn directory(f: &dyn ReadAt, path: &str) -> Result<(u64, u64, u64)> {
    let size = f.len();
    let mut tail = vec![0u8; size.min(TAIL) as usize];
    f.read_at(size - tail.len() as u64, &mut tail)?;
    // The last signature counts: the comment after the record makes its place variable
    let at = (0..=tail.len().saturating_sub(END_LEN))
        .rev()
        .find(|&i| tail[i..].starts_with(b"PK\x05\x06") && tail.len() - i >= END_LEN)
        .ok_or_else(|| {
            nx_err!("zip: no end-of-central-directory record found (not a zip, or truncated)")
        })?;
    let end = &tail[at..];
    let (mut count, mut len, mut off) = (le(end, 10, 2), le(end, 12, 4), le(end, 16, 4));
    if count == 0xFFFF || len == ESCAPE || off == ESCAPE {
        let locator = (size - end.len() as u64).checked_sub(20).ok_or_else(|| {
            nx_err!("{path}: zip64 locator missing before the end-of-central-directory record")
        })?;
        let mut loc = [0u8; 20];
        f.read_at(locator, &mut loc)?;
        if !loc.starts_with(b"PK\x06\x07") {
            return Err(nx_err!(
                "{path}: zip64 sizes but no zip64 end-of-central-directory locator"
            ));
        }
        let mut rec = [0u8; 56];
        f.read_at(le(&loc, 8, 8), &mut rec)?;
        if !rec.starts_with(b"PK\x06\x06") {
            return Err(nx_err!(
                "{path}: zip64 end-of-central-directory record not where its locator points"
            ));
        }
        (count, len, off) = (le(&rec, 32, 8), le(&rec, 40, 8), le(&rec, 48, 8));
    }
    if off > size || len > size - off {
        return Err(nx_err!(
            "{path}: central directory is outside the file (truncated zip?)"
        ));
    }
    Ok((off, len, count))
}

/// The data of the ZIP64 field (id 1) among an entry's extra fields
fn zip64_field(mut extra: &[u8]) -> Option<&[u8]> {
    while extra.len() >= 4 {
        let end = 4 + le(extra, 2, 2) as usize;
        let field = extra.get(4..end)?;
        if le(extra, 0, 2) == 1 {
            return Some(field);
        }
        extra = &extra[end..];
    }
    None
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

    /// The kept members' data offsets, each member's data checked; or the message without the zip's name
    fn list(file: &[u8]) -> std::result::Result<Vec<u64>, String> {
        let all = ncas(&file.to_vec(), "z.zip").map_err(|e| e.0.replace("z.zip: ", ""))?;
        for m in &all {
            assert_eq!((m.method, m.packed, m.size), (0, 5, 5));
            assert_eq!(&file[m.off as usize..][..5], b"DATA!");
        }
        Ok(all.iter().map(|m| m.off).collect())
    }

    #[test]
    fn keeps_the_nca_members() {
        let (fits, too_long) = ("n".repeat(251) + ".nca", "n".repeat(252) + ".nca");
        let members = ["notes.txt", "a/b.nca", ".NcA", "nca", &fits, &too_long];
        // a member is its header of 30 bytes, its name, 3 bytes of a field, 5 of data
        let at = |i: usize| {
            let before: usize = members[..i].iter().map(|n| 38 + n.len()).sum();
            (before + 33 + members[i].len()) as u64
        };
        for wide in [false, true] {
            for comment in [&b""[..], b"hello", &[7; 0xFFFF]] {
                let got = list(&zip(&members, wide, comment));
                assert_eq!(got, Ok(vec![at(1), at(2), at(4)]));
            }
        }
        assert_eq!(list(&zip(&[], false, b"")), Ok(vec![]));
    }

    #[test]
    fn the_last_end_record_counts() {
        let inner = zip(&["a.nca"], false, b"");
        let end = inner[inner.len() - END_LEN..].to_vec();
        // A whole record in the comment is taken for the zip's own; a signature with no room for a record is not
        assert_eq!(list(&zip(&["a.nca"], false, &end)), Ok(vec![38]));
        assert_eq!(list(&zip(&["a.nca"], false, b"PK\x05\x06")), Ok(vec![38]));
        let other = [&b"PK\x05\x06"[..], &[1; 18]].concat();
        assert_eq!(list(&zip(&["b.nca"], false, &other)), Err(OUTSIDE.into()));
    }

    const OUTSIDE: &str = "central directory is outside the file (truncated zip?)";
    const NO_END: &str = "zip: no end-of-central-directory record found (not a zip, or truncated)";

    #[test]
    fn refuses_what_does_not_fit() {
        let (small, wide) = (zip(&["a.nca"], false, b""), zip(&["a.nca"], true, b""));
        // 43 bytes of the member, its directory entry of 51 (wide: 84), then the ZIP64 record (56), its locator (20) and the end record
        let (dir, rec, loc, end) = (43, 43 + 84, 43 + 84 + 56, 43 + 84 + 76);
        let far = &(u64::MAX - 10).to_le_bytes()[..];
        let no_header = "local header missing at the offset its central directory entry names";
        let no_record = "zip64 end-of-central-directory record not where its locator points";
        let no_locator = "zip64 sizes but no zip64 end-of-central-directory locator";
        for (file, at, bytes, why) in [
            (&small, 0, &b"X"[..], no_header),
            (&small, 26, b"\xff\xff", "entry data runs past"),
            (&small, dir, b"X", "bad central directory entry at +0"),
            (
                &small,
                dir + 28,
                b"\x06",
                "central directory entry runs past",
            ),
            (&small, dir + 42, b"\xff\xff\xff\x00", "local header offset"),
            (&small, dir + 42, b"\xff\xff\xff\xff", "entry needs a zip64"),
            (&small, dir + 51, b"X", NO_END),
            (
                &small,
                dir + 51 + 10,
                b"\x02",
                "central directory has 1 entries, expected 2",
            ),
            (&small, dir + 51 + 12, b"\xff\xff", OUTSIDE),
            (&small, dir + 51 + 10, b"\xff\xff", no_locator),
            (&wide, loc, b"X", no_locator),
            (&wide, loc + 8, b"\xff\xff", "read beyond the end"),
            (&wide, loc + 8, far, "read beyond the end"),
            (&wide, rec, b"X", no_record),
            (&wide, rec + 48, far, OUTSIDE),
            (&wide, rec + 40, far, OUTSIDE),
            (&wide, dir + 51 + 5 + 4 + 16, far, "local header offset"),
            (&wide, dir + 51 + 5 + 4 + 8, far, "entry data runs past"),
        ] {
            let mut bad = file.to_vec();
            bad[at..at + bytes.len()].copy_from_slice(bytes);
            let got = list(&bad).unwrap_err();
            assert!(got.starts_with(why), "{bytes:?} at {at}: {got}");
        }
        assert_eq!(&wide[end..end + 4], b"PK\x05\x06");
        assert!(
            list(&wide[end..])
                .unwrap_err()
                .starts_with("zip64 locator missing")
        );
        for n in 0..small.len() {
            assert_eq!(list(&small[..n]), Err(NO_END.into()));
        }
    }

    #[test]
    fn zip64_field_too_short_leaves_the_escape() {
        let mut file = zip(&["a.nca"], true, b"");
        // Three values become two and a field of 4 bytes: the header offset stays 0xFFFFFFFF
        file[43 + 51 + 5 + 2] = 16;
        file[43 + 51 + 5 + 4 + 16..][..4].copy_from_slice(&[9, 0, 4, 0]);
        assert_eq!(list(&file), Err("local header offset out of range".into()));
    }
}
