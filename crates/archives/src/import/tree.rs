// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! The files of a section, a PFS0's or a RomFS's, as a tree in name order (bytes, a shorter name first). `off` is a file's place in the section.

use crate::nx::nca::{FS_ROMFS, Nca};
use crate::nx::read_at::{u32le, u64le};
use crate::nx::{Result, nx_err};

const NONE: u32 = u32::MAX;

#[derive(Default)]
pub struct Node {
    pub name: Vec<u8>,
    pub is_dir: bool,
    pub kids: Vec<usize>,
    pub off: u64,
    pub size: u64,
}

/// nodes[0] is the root folder
pub struct Tree {
    pub nodes: Vec<Node>,
}

/// A name for messages
pub fn text(name: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(name)
}

impl Tree {
    fn new() -> Self {
        let root = Node {
            is_dir: true,
            ..Node::default()
        };
        Self { nodes: vec![root] }
    }

    fn add(&mut self, dir: usize, mut n: Node) -> Result<usize> {
        // a name ends where a C string would: the host reads it as one
        n.name
            .truncate(n.name.iter().position(|&b| b == 0).unwrap_or(n.name.len()));
        let at = self.nodes[dir]
            .kids
            .binary_search_by(|&k| self.nodes[k].name.cmp(&n.name));
        let Err(at) = at else {
            return Err(nx_err!("repeated name {}", text(&n.name)));
        };
        let id = self.nodes.len();
        self.nodes[dir].kids.insert(at, id);
        self.nodes.push(n);
        Ok(id)
    }

    /// The node of a path like "a/b"
    pub fn find(&self, path: &str) -> Option<&Node> {
        let mut at = &self.nodes[0];
        for name in path.split('/').filter(|n| !n.is_empty()) {
            let kid = at
                .kids
                .iter()
                .find(|&&k| self.nodes[k].name == name.as_bytes())?;
            at = &self.nodes[*kid];
        }
        Some(at)
    }

    /// The same for a file
    pub fn file(&self, path: &str) -> Option<&Node> {
        self.find(path).filter(|n| !n.is_dir)
    }

    /// What lies in the root folder
    pub fn top(&self) -> impl Iterator<Item = &Node> {
        self.nodes[0].kids.iter().map(|&k| &self.nodes[k])
    }
}

/// A small file whole
pub fn read_whole(n: &Nca, sec: usize, f: &Node, max: u64) -> Result<Vec<u8>> {
    if f.size > max {
        return Err(nx_err!("{} is too large ({} bytes)", text(&f.name), f.size));
    }
    let mut b = vec![0; f.size as usize];
    n.read(sec, f.off, &mut b)?;
    Ok(b)
}

/// The files of a PFS0 section (an ExeFS)
pub fn pfs0(n: &Nca, sec: usize) -> Result<Tree> {
    let mut t = Tree::new();
    for (name, off, size) in n.pfs0_entries(sec)? {
        t.add(
            0,
            Node {
                name,
                off,
                size,
                ..Node::default()
            },
        )?;
    }
    Ok(t)
}

/// The RomFS of a section
pub fn romfs(n: &Nca, sec: usize) -> Result<Tree> {
    let s = n.sec(sec)?;
    if s.fs_type != FS_ROMFS {
        return Err(nx_err!("{}: section {sec} is not a RomFS", n.id));
    }
    let mut h = [0u8; 0x50];
    n.read(sec, s.data_off, &mut h)?;
    if u64le(&h, 0) != 0x50 {
        return Err(nx_err!(
            "{}: section {sec} has no RomFS header (wrong key or base?)",
            n.id
        ));
    }
    let (dirs, files) = (u64le(&h, 0x20), u64le(&h, 0x40));
    if dirs > 512 << 20 || files > 512 << 20 {
        return Err(nx_err!("{}: RomFS tables too large", n.id));
    }
    let table = |at: usize, size: u64| {
        let mut b = vec![0u8; size as usize];
        let off = s.data_off.checked_add(u64le(&h, at));
        let off = off.ok_or_else(|| nx_err!("{}: RomFS tables out of range", n.id))?;
        n.read(sec, off, &mut b).map(|()| b)
    };
    let mut w = Walk {
        dirs: table(0x18, dirs)?,
        files: table(0x38, files)?,
        data: s.data_off.wrapping_add(u64le(&h, 0x48)),
        dirs_left: dirs / 0x18,
        files_left: files / 0x20,
        tree: Tree::new(),
    };
    w.dir(0, 0, 0)?;
    Ok(w.tree)
}

/// `dirs_left`, `files_left`: how many more entries the walk may visit. A sound RomFS visits each entry once, and an entry takes at least 0x18 (directory) or
/// 0x20 (file) bytes of its table; entries that share children would otherwise make the tree grow exponentially with the depth
struct Walk {
    dirs: Vec<u8>,
    files: Vec<u8>,
    data: u64,
    dirs_left: u64,
    files_left: u64,
    tree: Tree,
}

/// The entry at `at` of a table, `head` bytes and its name after them; None: its head or its name lies outside
fn entry(table: &[u8], at: u32, head: usize) -> Option<(&[u8], Option<&[u8]>)> {
    let e = table.get(at as usize..)?;
    let (h, rest) = e.split_at_checked(head)?;
    Some((h, rest.get(..u32le(h, head - 4) as usize)))
}

impl Walk {
    fn dir(&mut self, at: u32, to: usize, depth: u32) -> Result<()> {
        if depth > 64 {
            return Err(nx_err!("RomFS too deep"));
        }
        let outside = || nx_err!("RomFS directory entry out of range");
        let (h, _) = entry(&self.dirs, at, 0x18).ok_or_else(outside)?;
        let (mut child, mut file) = (u32le(h, 8), u32le(h, 12));
        while file != NONE {
            let (h, name) = entry(&self.files, file, 0x20)
                .ok_or_else(|| nx_err!("RomFS file entry out of range"))?;
            self.files_left = self
                .files_left
                .checked_sub(1)
                .ok_or_else(|| nx_err!("RomFS has more files than its table holds"))?;
            let name = name.ok_or_else(|| nx_err!("RomFS file name out of range"))?;
            let n = Node {
                name: name.to_vec(),
                off: self.data.wrapping_add(u64le(h, 8)),
                size: u64le(h, 16),
                ..Node::default()
            };
            file = u32le(h, 4);
            self.tree.add(to, n)?;
        }
        while child != NONE {
            let (h, name) = entry(&self.dirs, child, 0x18).ok_or_else(outside)?;
            self.dirs_left = self
                .dirs_left
                .checked_sub(1)
                .ok_or_else(|| nx_err!("RomFS has more directories than its table holds"))?;
            let name = name.ok_or_else(|| nx_err!("RomFS directory name out of range"))?;
            let n = Node {
                name: name.to_vec(),
                is_dir: true,
                ..Node::default()
            };
            let next = u32le(h, 4);
            let id = self.tree.add(to, n)?;
            self.dir(child, id, depth + 1)?;
            child = next;
        }
        Ok(())
    }
}
