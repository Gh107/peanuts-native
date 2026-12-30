// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The flat index of a RomFS, for the archive reader (direct.rs) and the standalone importer (crates/rt-host/src/nx_flat.rs), so with only `core`: entry 0
//! is the root, a directory's children follow one another in name order (bytes, a shorter prefix first), directories breadth first, and a path is found by
//! binary search.

use core::cmp::Ordering;

/// One entry, laid out as libnximport's NxRomfsEnt (nximport.h): a file's size, or a directory's child count and first child
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RomfsEnt {
    pub size: u64,
    pub first: u64,
    pub name_off: u32,
    pub name_len: u16,
    pub is_dir: u8,
    pub pad: u8,
}

use super::table_raw::Entry;

impl Entry for RomfsEnt {
    fn set_name(&mut self, at: u32, len: u16, dir: bool) {
        self.name_off = at;
        self.name_len = len;
        self.is_dir = dir as u8;
    }
    fn set_file(&mut self, size: u64, off: u64, offsets: &mut [u64], k: usize) -> Option<()> {
        self.size = size;
        *offsets.get_mut(k)? = off;
        Some(())
    }
    fn set_children(&mut self, first: u64, count: u64) {
        self.first = first;
        self.size = count;
    }
}

/// The entry of a path relative to the root ('/' or '\\' between names; "." passed over), 0 the root; None when there is none
pub(crate) fn find(e: &[RomfsEnt], names: &[u8], path: &[u8]) -> Option<usize> {
    let mut k = 0usize;
    for part in path
        .split(|&b| b == b'/' || b == b'\\')
        .filter(|p| !p.is_empty() && *p != b".")
    {
        let d = e.get(k).filter(|d| d.is_dir != 0)?;
        let (mut lo, mut hi) = (d.first as usize, d.first as usize + d.size as usize);
        // not binary_search_by, which goes on to the last step after the name was met
        k = loop {
            if lo >= hi {
                return None;
            }
            let mid = lo + (hi - lo) / 2;
            let x = e.get(mid)?;
            let name = names.get(x.name_off as usize..)?;
            match name.get(..x.name_len as usize)?.cmp(part) {
                Ordering::Equal => break mid,
                Ordering::Less => lo = mid + 1,
                Ordering::Greater => hi = mid,
            }
        };
    }
    Some(k)
}

#[cfg(test)]
mod tests {
    use super::super::table_raw::{name_ok, range};
    use super::*;

    use super::super::table_raw::{Layout, Tables};

    #[test]
    fn breadth_first_in_name_order() {
        // Root with two directories and one file. The first directory has
        // an empty subdirectory and a file, the second a file of the same name.
        let mut dm = [0u8; 112];
        let mut fm = [0u8; 108];
        for (at, next, dir, file, name) in [
            (0, !0, 24, 0, ""),
            (24, 52, 80, 36, "a"),
            (52, !0, !0, 72, "b"),
            (80, !0, !0, !0, "empty"),
        ] {
            for (k, v) in [(4, next), (8, dir), (12, file), (20, name.len() as u32)] {
                dm[at + k..at + k + 4].copy_from_slice(&v.to_le_bytes());
            }
            dm[at + 24..at + 24 + name.len()].copy_from_slice(name.as_bytes());
        }
        for (at, size, name) in [(0, 4, "a.b"), (36, 3, "x"), (72, 5, "x")] {
            fm[at + 4..at + 8].fill(255);
            fm[at + 8] = size * 10;
            fm[at + 16] = size;
            fm[at + 28] = name.len() as u8;
            fm[at + 32..at + 32 + name.len()].copy_from_slice(name.as_bytes());
        }
        let layout = Layout {
            dm: 0,
            dms: 112,
            fm: 0,
            fms: 108,
            data: 0,
            end: 100,
        };
        let t = Tables {
            dm: &dm,
            fm: &fm,
            layout: &layout,
        };
        let c = t.plan().unwrap();
        assert_eq!((c.entries, c.names, c.width), (7, 12, 3));
        let mut e = [RomfsEnt::default(); 7];
        let (mut offs, mut names, mut scratch) = ([0; 7], [0; 12], [0; 10]);
        t.fill(&mut e, &mut offs, &mut names, &mut scratch).unwrap();
        assert_eq!(&names, b"aa.bbemptyxx");
        assert_eq!(
            e.map(|x| (x.is_dir, x.first, x.size)),
            [
                (1, 1, 3),
                (1, 4, 2),
                (0, 0, 4),
                (1, 6, 1),
                (1, 7, 0),
                (0, 0, 3),
                (0, 0, 5)
            ]
        );
        assert_eq!(offs, [0, 0, 40, 0, 0, 30, 50]);
        for (path, want) in [
            ("", Some(0)),
            ("/./", Some(0)),
            ("a", Some(1)),
            ("a.b/", Some(2)),
            ("a.b/.", Some(2)),
            ("\\b\\.//x", Some(6)),
            ("a/empty", Some(4)),
            ("a/empty/x", None),
            ("a.b/x", None),
            ("..", None),
            ("a.", None),
            ("c", None),
        ] {
            assert_eq!(find(&e, &names, path.as_bytes()), want, "{path}");
        }
        assert!(
            t.fill(&mut e[..6], &mut offs, &mut names, &mut scratch)
                .is_err()
        );
        assert!(
            t.fill(
                &mut [RomfsEnt::default(); 8],
                &mut [0; 8],
                &mut names,
                &mut [0; 11]
            )
            .is_err()
        );
    }

    #[test]
    fn read_range() {
        assert_eq!(range(10, 6, 5, 8), Some((15, 1)));
        assert_eq!(range(10, 6, u64::MAX, 1), Some((10, 0)));
        assert_eq!(range(u64::MAX - 1, 4, 1, 4), None);
        assert_eq!(range(u64::MAX - 1, 4, 2, 4), None);
    }

    #[test]
    fn names_no_path_can_hold() {
        let long: &'static str = "n".repeat(0x301).leak();
        for (name, ok) in [
            (&long[1..], true),
            (long, false),
            ("", false),
            (".", false),
            ("..", false),
            ("a/b", false),
            ("a\0b", false),
            ("...", true),
        ] {
            assert_eq!(name_ok(name.as_bytes()), ok, "{name}");
        }
    }
}
#[cfg(test)]
mod table_tests {
    use super::super::table_raw::{Layout, Tables};
    type Result<T> = core::result::Result<T, &'static core::ffi::CStr>;
    use super::*;

    #[test]
    fn header_must_fit_the_virtual_section() {
        let mut h = [0; 80];
        h[0] = 80;
        h[0x18] = 80;
        h[0x20] = 24;
        assert!(Layout::parse(&h, 100, 204).is_ok());
        assert!(Layout::parse(&h, 100, 203).is_err());
        h[0x38..0x40].fill(255);
        assert!(Layout::parse(&h, 100, u64::MAX).is_err());
        assert!(Layout::parse(&h[..72], 0, 204).is_err());
    }

    fn build(dm: &[u8], fm: &[u8]) -> Result<()> {
        let layout = Layout {
            dm: 0,
            dms: dm.len() as u64,
            fm: 0,
            fms: fm.len() as u64,
            data: 32,
            end: 64,
        };
        let t = Tables {
            dm,
            fm,
            layout: &layout,
        };
        let p = t.plan()?;
        t.fill(
            &mut vec![RomfsEnt::default(); p.entries],
            &mut vec![0; p.entries],
            &mut vec![0; p.names],
            &mut vec![0; p.entries + p.width],
        )
    }

    #[test]
    fn duplicate_names_cycles_and_truncated_tables() {
        let mut root = [0; 24];
        root[8..12].fill(255);
        let mut fm = [0; 72];
        fm[4] = 36;
        fm[40..44].fill(255);
        fm[28] = 1;
        fm[64] = 1;
        fm[32] = b'z';
        fm[68] = b'a';
        assert!(build(&root, &fm).is_ok());
        assert!(build(&root, &fm[..68]).is_err());
        fm[68] = b'z';
        assert_eq!(build(&root, &fm), Err(c"repeated name in RomFS"));
        fm[68] = 0;
        assert!(build(&root, &fm).is_err());
        fm[68] = b'a';
        fm[40..44].fill(0);
        assert_eq!(
            build(&root, &fm),
            Err(c"RomFS has more files than its table holds")
        );
        root[8..12].fill(0);
        assert!(build(&root, &fm).is_err());
    }

    #[test]
    fn reject_file_outside_image_before_first_read() {
        let mut root = [0; 24];
        root[8..12].fill(255);
        let mut file = [0; 36];
        file[4..8].fill(255);
        file[28] = 1;
        file[32] = b'x';
        file[8] = 31;
        file[16] = 1;
        assert!(build(&root, &file).is_ok());
        file[16] = 2;
        assert!(build(&root, &file).is_err());
        file[8..16].fill(255);
        assert!(build(&root, &file).is_err());
    }
}
