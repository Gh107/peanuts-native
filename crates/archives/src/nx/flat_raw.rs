// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The flat index of a RomFS, for the archive reader (direct.rs) and the standalone importer (crates/rt-host/src/nx_flat.rs), so with only `core`: entry 0
//! is the root, a directory's children follow one another in name order (bytes, a shorter prefix first), directories breadth first, and a path is found by
//! binary search. The tree it is made of keeps each directory's children in that order, without a repeated name.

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

/// A directory's child in the tree; a file's size and its offset in the section
pub(crate) struct Kid<'a, N> {
    pub node: N,
    pub name: &'a [u8],
    pub dir: bool,
    pub size: u64,
    pub off: u64,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Count {
    /// the root included
    pub entries: u64,
    /// the bytes of all names
    pub names: u64,
    pub dirs: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Bad {
    Name,
    TooMany,
}

/// A name a path can hold, and no longer than a RomFS path may be. A loop: `contains` leaves a call into `core`, which the importer has not
fn name_ok(n: &[u8]) -> bool {
    !n.is_empty() && n.len() <= 0x300 && n.iter().all(|&b| b != b'/') && n != b"." && n != b".."
}

fn add<'a, N, I: Iterator<Item = Kid<'a, N>>>(d: N, kids: fn(N) -> I, c: &mut Count) -> bool {
    c.dirs += 1;
    kids(d).all(|k| {
        c.entries += 1;
        c.names += k.name.len() as u64;
        name_ok(k.name) && (!k.dir || add(k.node, kids, c))
    })
}

/// The room the index of a tree takes
pub(crate) fn count<'a, N, I: Iterator<Item = Kid<'a, N>>>(
    root: N,
    kids: fn(N) -> I,
) -> Result<Count, Bad> {
    let mut c = Count {
        entries: 1,
        ..Count::default()
    };
    if !add(root, kids, &mut c) {
        return Err(Bad::Name);
    }
    if c.entries > u32::MAX as u64 || c.names > u32::MAX as u64 {
        return Err(Bad::TooMany);
    }
    Ok(c)
}

/// The index of a tree, into zeroed arrays of the lengths `count` gave (`queue`: one for each directory); `offs` takes the files' offsets. None: they are not
pub(crate) fn fill<'a, N: Copy, I: Iterator<Item = Kid<'a, N>>>(
    root: N,
    kids: fn(N) -> I,
    queue: &mut [N],
    e: &mut [RomfsEnt],
    offs: &mut [u64],
    mut names: &mut [u8],
) -> Option<()> {
    let (mut k, mut tail, mut me, mut at) = (1usize, 1usize, 0usize, 0usize);
    *queue.first_mut()? = root;
    e.first_mut()?.is_dir = 1;
    for head in 0..queue.len() {
        let d = *queue.get(head)?;
        // directories are queued in the order of their entries
        while e.get(me)?.is_dir == 0 {
            me += 1;
        }
        let first = k;
        for c in kids(d) {
            let (name, rest) = names.split_at_mut_checked(c.name.len())?;
            name.copy_from_slice(c.name);
            names = rest;
            let x = e.get_mut(k)?;
            x.name_off = at as u32;
            x.name_len = c.name.len() as u16;
            at += c.name.len();
            if c.dir {
                x.is_dir = 1;
                *queue.get_mut(tail)? = c.node;
                tail += 1;
            } else {
                x.size = c.size;
                *offs.get_mut(k)? = c.off;
            }
            k += 1;
        }
        let x = e.get_mut(me)?;
        x.first = first as u64;
        x.size = (k - first) as u64;
        me += 1;
    }
    (k == e.len() && names.is_empty()).then_some(())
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
    use super::*;

    struct Node(&'static str, u64, Vec<Node>);
    fn kids(d: &Node) -> impl Iterator<Item = Kid<'_, &Node>> {
        d.2.iter().map(|n| Kid {
            node: n,
            name: n.0.trim_end_matches('/').as_bytes(),
            dir: n.0.ends_with('/'),
            size: n.1,
            off: n.1 * 10,
        })
    }
    fn file(name: &'static str, size: u64) -> Node {
        Node(name, size, vec![])
    }
    fn dir(name: &'static str, kids: Vec<Node>) -> Node {
        Node(name, 0, kids)
    }

    #[test]
    fn breadth_first_in_name_order() {
        let t = dir(
            "/",
            vec![
                dir("a/", vec![dir("empty/", vec![]), file("x", 3)]),
                file("a.b", 4),
                dir("b/", vec![file("x", 5)]),
            ],
        );
        let c = count(&t, kids).unwrap();
        assert_eq!((c.entries, c.names, c.dirs), (7, 12, 4));
        let mut e = [RomfsEnt::default(); 7];
        let (mut offs, mut names, mut queue) = ([0; 7], [0; 12], [&t; 4]);
        fill(&t, kids, &mut queue, &mut e, &mut offs, &mut names).unwrap();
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
        let short = fill(&t, kids, &mut queue, &mut e[..6], &mut offs, &mut names);
        assert!(short.is_none());
        let mut long = [RomfsEnt::default(); 8];
        let long = fill(&t, kids, &mut queue, &mut long, &mut [0; 8], &mut names);
        assert!(long.is_none());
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
            ("...", true),
        ] {
            let t = dir("/", vec![dir("d/", vec![file(name, 1)])]);
            assert_eq!(count(&t, kids).is_ok(), ok, "{name}");
        }
    }
}
