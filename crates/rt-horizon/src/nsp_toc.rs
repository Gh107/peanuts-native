// SPDX-License-Identifier: GPL-3.0-only
// The rules are based on the C implementation in engine/host/nsp_toc.h and on packer/nsp.py.
//! A plaintext NSP (NSP Box: a PFS0 of unsigned NCAs) read where it is, for `nup_image.rs`: the TOC of a NUP file (SPEC section 3)
//! that describes it, every RomFS file a raw extent of the NSP. The reader goes on with it as with the TOC of a `.nup`.
//!
//! A package is `update/<version>` for a game of that version, `base` for version 0 and `addon/<title ID>` for a DLC, each with only
//! its RomFS: the host reads no ExeFS or control data from a container. There are no keys here: an NCA whose header is not plain
//! "NCA3", an encrypted section and the content record of a patch are refused.
//!
//! The file is a player's, so nothing it says is trusted: each offset is checked against what holds it, a table that leads back
//! into itself ends the read, and a table there is no memory for is an error, not the end of the process.
//!
//! No other module is used here: the tests that build the host's file system without the whole Rust core compile this file alone.

use std::ffi::{c_char, c_int, c_void};
use std::fmt::Arguments;
use std::io::Write;

/// An open NSP: `read` fills `n` bytes from `offset` and answers 0 if it cannot.
#[repr(C)]
pub struct PnNspFile {
    pub fd: c_int,
    pub size: u64,
    pub read: unsafe extern "C" fn(fd: c_int, out: *mut c_void, n: usize, offset: i64) -> c_int,
}

/// The TOC, in memory of the caller's `alloc`.
#[repr(C)]
pub struct PnNspToc {
    pub data: *mut u8,
    pub size: u64,
    pub packages: u32,
}

/// What is wrong with the file, for the log: bytes, as a name in it may be no UTF-8.
type Why = Vec<u8>;
type Res<T> = Result<T, Why>;

fn why(text: Arguments) -> Why {
    text.to_string().into_bytes()
}

/// `why`, after the name of the entry it is about.
fn of(name: &[u8], text: Arguments) -> Why {
    let mut w = name.to_vec();
    let _ = write!(w, ": {text}");
    w
}

fn no_memory<E>(_: E) -> Why {
    why(format_args!("out of memory"))
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(*b[at..].first_chunk().unwrap())
}

pub fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(*b[at..].first_chunk().unwrap())
}

/// `n` more bytes for `v`, or an error where `Vec` would end the process.
fn push_all<T: Copy>(v: &mut Vec<T>, items: &[T]) -> Res<()> {
    v.try_reserve(items.len()).map_err(no_memory)?;
    v.extend_from_slice(items);
    Ok(())
}

/// Bytes of the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Extent {
    off: u64,
    size: u64,
}

impl Extent {
    /// The part of this extent at `off`; None if it is not all inside.
    fn part(self, off: u64, size: u64) -> Option<Self> {
        (off <= self.size && size <= self.size - off).then(|| Self {
            off: self.off + off,
            size,
        })
    }
}

struct Entry {
    name: Vec<u8>,
    at: Extent,
}

/// The data of an NCA's section.
enum Section {
    Pfs0(Extent),
    RomFs(Extent),
}

struct Nca {
    content_type: u8,
    program: u64,
    sections: Vec<Section>,
}

struct Nsp<'a> {
    size: u64,
    read: &'a dyn Fn(&mut [u8], u64) -> bool,
}

/// The longest name of a PFS0 entry.
const NAME_MAX: usize = 71;
const NCA_HEADER: usize = 0xC00;
/// A folder's entry in a RomFS's tables without its name, and a file's.
const DIR_ENTRY: usize = 0x18;
const FILE_ENTRY: usize = 0x20;
/// No sibling, child or file.
const END: u32 = 0xFFFF_FFFF;
const DEPTH_MAX: u32 = 255;
const PACKAGES_MAX: usize = 64;

impl Nsp<'_> {
    fn fill(&self, out: &mut [u8], off: u64) -> bool {
        let n = out.len() as u64;
        off <= self.size && n <= self.size - off && (self.read)(out, off)
    }

    /// `n` bytes at `off`. The file is asked first whether it is that long, so that a wrong size takes no memory.
    fn bytes(&self, off: u64, n: u64, cannot: Arguments) -> Res<Vec<u8>> {
        if off > self.size || n > self.size - off {
            return Err(why(cannot));
        }
        let n = usize::try_from(n).map_err(no_memory)?;
        let mut out = Vec::new();
        out.try_reserve_exact(n).map_err(no_memory)?;
        out.resize(n, 0);
        if !self.fill(&mut out, off) {
            return Err(why(cannot));
        }
        Ok(out)
    }

    fn pfs0(&self, at: Extent) -> Res<Vec<Entry>> {
        let mut head = [0; 0x10];
        if at.size < 0x10 || !self.fill(&mut head, at.off) || head[..4] != *b"PFS0" {
            return Err(why(format_args!("not a plaintext PFS0")));
        }
        let (count, names) = (u32_at(&head, 4), u32_at(&head, 8));
        let records = 0x18 * u64::from(count);
        let tables = records + u64::from(names);
        let data = 0x10 + tables;
        if count > 1 << 20 || data > at.size {
            return Err(why(format_args!("the PFS0 header is cut off")));
        }
        let tables = self.bytes(
            at.off + 0x10,
            tables,
            format_args!("cannot read the PFS0 table"),
        )?;
        let (records, names) = tables.split_at(records as usize);
        let files = Extent {
            off: at.off + data,
            size: at.size - data,
        };
        let mut out = Vec::new();
        out.try_reserve_exact(count as usize).map_err(no_memory)?;
        for (i, r) in records.chunks_exact(0x18).enumerate() {
            let name = names.get(u32_at(r, 16) as usize..).unwrap_or(&[]);
            let file = files.part(u64_at(r, 0), u64_at(r, 8));
            let Some(at) = file.filter(|_| !name.is_empty()) else {
                return Err(why(format_args!("PFS0 entry {i} is outside it")));
            };
            let name = name.split(|&c| c == 0).next().unwrap_or(&[]);
            if name.is_empty() || name.len() > NAME_MAX || name.contains(&b'/') {
                return Err(why(format_args!("PFS0 entry {i} has a bad name")));
            }
            let name = name.to_vec();
            out.push(Entry { name, at });
        }
        Ok(out)
    }

    fn nca(&self, e: &Entry) -> Res<Nca> {
        let mut h = [0; NCA_HEADER];
        if e.at.size < NCA_HEADER as u64 || !self.fill(&mut h, e.at.off) {
            return Err(of(&e.name, format_args!("shorter than an NCA header")));
        }
        if h[0x200..0x204] != *b"NCA3" {
            return Err(of(
                &e.name,
                format_args!(
                    "no plain NCA3 header (an encrypted, retail NCA: only plaintext NSPs are read, with no keys)"
                ),
            ));
        }
        let mut sections = Vec::new();
        for i in 0..4 {
            let bad = |text: Arguments| of(&e.name, format_args!("section {i}{text}"));
            let (start, end) = (
                u32_at(&h, 0x240 + 16 * i).into(),
                u32_at(&h, 0x244 + 16 * i).into(),
            );
            if (start, end) == (0u64, 0u64) {
                continue;
            }
            // The first 6 blocks are the header.
            if start < 6 || end <= start || end * 512 > e.at.size {
                return Err(bad(format_args!(" is outside the NCA")));
            }
            let span = Extent {
                off: e.at.off + start * 512,
                size: (end - start) * 512,
            };
            let fs = &h[0x400 + 0x200 * i..][..0x200];
            let (kind, hash, encryption) = (fs[2], fs[3], fs[4]);
            if encryption != 1 {
                return Err(bad(format_args!(" is encrypted (type {encryption})")));
            }
            let part = |at: usize| span.part(u64_at(fs, at), u64_at(fs, at + 8));
            sections.push(match (kind, hash) {
                // Hierarchical SHA-256.
                (1, 2) => Section::Pfs0(
                    part(0x40).ok_or_else(|| bad(format_args!(": the PFS0 is outside it")))?,
                ),
                // IVFC: the data is the last level.
                (0, 3) => {
                    if fs[8..12] != *b"IVFC" {
                        return Err(bad(format_args!(": no IVFC header")));
                    }
                    let levels = u32_at(fs, 0x14);
                    if !(3..=7).contains(&levels) {
                        return Err(bad(format_args!(": {levels} IVFC levels")));
                    }
                    Section::RomFs(
                        part(0x18 + 24 * (levels as usize - 2))
                            .ok_or_else(|| bad(format_args!(": the RomFS is outside it")))?,
                    )
                }
                _ => {
                    return Err(bad(format_args!(
                        ": filesystem {kind} with hash {hash} is not read"
                    )));
                }
            });
        }
        Ok(Nca {
            content_type: h[0x205],
            program: u64_at(&h, 0x210),
            sections,
        })
    }

    /// The `.cnmt` in the metadata NCA `e`.
    fn content_meta(&self, e: &Entry) -> Res<Vec<u8>> {
        let nca = self.nca(e)?;
        let (1, Some(&Section::Pfs0(at))) = (nca.content_type, nca.sections.first()) else {
            return Err(of(&e.name, format_args!("not a metadata NCA")));
        };
        let files = self.pfs0(at)?;
        let [Entry { at, .. }] = files[..] else {
            return Err(of(&e.name, format_args!("expected one .cnmt")));
        };
        if !(0x30..=1 << 20).contains(&at.size) {
            return Err(of(&e.name, format_args!("expected one .cnmt")));
        }
        self.bytes(at.off, at.size, format_args!("cannot read the .cnmt"))
            .map_err(|w| of(&e.name, format_args!("{}", String::from_utf8_lossy(&w))))
    }
}

#[derive(Clone, Copy, Default)]
struct Name {
    off: u32,
    len: u32,
}

#[derive(Clone, Copy, Default)]
struct Dir {
    name: Name,
    first: u32,
    count: u32,
}

#[derive(Clone, Copy)]
struct File {
    name: Name,
    at: Extent,
}

#[derive(Clone, Copy)]
enum Child {
    Dir(u32),
    File(u32),
}

struct Package {
    title: u64,
    version: u32,
    root: u32,
    romfs: u32,
    addon: bool,
}

/// The TOC as it is built.
#[derive(Default)]
struct Toc {
    packages: Vec<Package>,
    dirs: Vec<Dir>,
    files: Vec<File>,
    /// The children of each folder, side by side. A file's ID follows from the number of folders, known only at the end.
    children: Vec<Child>,
    names: Vec<u8>,
}

/// The tables of a RomFS being walked.
struct RomFs<'a> {
    dirs: &'a [u8],
    files: &'a [u8],
    data: Extent,
    /// How many entries there can still be: more means that the tables lead back into themselves.
    dirs_left: usize,
    files_left: usize,
}

impl Toc {
    fn name(&mut self, name: &[u8]) -> Res<Name> {
        let off = u32::try_from(self.names.len()).map_err(no_memory)?;
        push_all(&mut self.names, name)?;
        let len = name.len() as u32;
        Ok(Name { off, len })
    }

    fn named(&self, n: Name) -> &[u8] {
        &self.names[n.off as usize..][..n.len as usize]
    }

    fn dir(&mut self, name: &[u8]) -> Res<u32> {
        let name = self.name(name)?;
        let dir = Dir {
            name,
            ..Dir::default()
        };
        push_all(&mut self.dirs, &[dir])?;
        Ok(self.dirs.len() as u32 - 1)
    }

    /// The folder at `at` of the tables, with all in it: its ID. Its children are sorted by the bytes of their names: the format does
    /// not say in which order the tables have them.
    fn walk(&mut self, r: &mut RomFs, at: usize, name: &[u8], depth: u32) -> Res<u32> {
        if depth > DEPTH_MAX {
            return Err(why(format_args!("RomFS nested too deep")));
        }
        let me = self.dir(name)?;
        let mut children = Vec::new();
        let mut next = u32_at(r.dirs, at + 8);
        while next != END {
            let entry = r.dirs.get(next as usize..).unwrap_or(&[]);
            if r.dirs_left == 0 || entry.len() < DIR_ENTRY {
                return Err(why(format_args!("bad or cyclic RomFS directory")));
            }
            r.dirs_left -= 1;
            let (head, rest) = entry.split_at(DIR_ENTRY);
            let Some(name) = rest.get(..u32_at(head, 20) as usize) else {
                return Err(why(format_args!("RomFS directory name out of bounds")));
            };
            let id = self.walk(r, next as usize, name, depth + 1)?;
            push_all(
                &mut children,
                &[(self.dirs[id as usize].name, Child::Dir(id))],
            )?;
            next = u32_at(head, 4);
        }
        next = u32_at(r.dirs, at + 12);
        while next != END {
            let entry = r.files.get(next as usize..).unwrap_or(&[]);
            if r.files_left == 0 || entry.len() < FILE_ENTRY {
                return Err(why(format_args!("bad or cyclic RomFS file")));
            }
            r.files_left -= 1;
            let (head, rest) = entry.split_at(FILE_ENTRY);
            let name = rest.get(..u32_at(head, 28) as usize);
            let data = r.data.part(u64_at(head, 8), u64_at(head, 16));
            let (Some(name), Some(mut at)) = (name, data) else {
                return Err(why(format_args!("RomFS file out of bounds")));
            };
            if at.size == 0 {
                at.off = 0;
            }
            let name = self.name(name)?;
            push_all(
                &mut children,
                &[(name, Child::File(self.files.len() as u32))],
            )?;
            push_all(&mut self.files, &[File { name, at }])?;
            next = u32_at(head, 4);
        }
        children.sort_by(|a, b| self.named(a.0).cmp(self.named(b.0)));
        self.dirs[me as usize].first = self.children.len() as u32;
        self.dirs[me as usize].count = children.len() as u32;
        self.children
            .try_reserve(children.len())
            .map_err(no_memory)?;
        self.children.extend(children.iter().map(|c| c.1));
        Ok(me)
    }

    /// The RomFS at `at` as folders: its root's ID.
    fn romfs(&mut self, nsp: &Nsp, at: Extent) -> Res<u32> {
        let mut h = [0; 0x50];
        if at.size < 0x50 || !nsp.fill(&mut h, at.off) || u64_at(&h, 0) != 0x50 {
            return Err(why(format_args!("bad RomFS header")));
        }
        let table = |field| at.part(u64_at(&h, field), u64_at(&h, field + 8));
        let data = u64_at(&h, 0x48);
        let (Some(dirs), Some(files), true) = (table(0x18), table(0x38), data <= at.size) else {
            return Err(why(format_args!("RomFS tables out of bounds")));
        };
        if dirs.size < DIR_ENTRY as u64 {
            return Err(why(format_args!("RomFS tables out of bounds")));
        }
        let read =
            |t: Extent| nsp.bytes(t.off, t.size, format_args!("cannot read the RomFS tables"));
        let (dirs, files) = (read(dirs)?, read(files)?);
        let mut tables = RomFs {
            dirs: &dirs,
            files: &files,
            data: Extent {
                off: at.off + data,
                size: at.size - data,
            },
            dirs_left: dirs.len() / DIR_ENTRY + 1,
            files_left: files.len() / FILE_ENTRY + 1,
        };
        self.walk(&mut tables, 0, b"", 0)
    }

    /// The package whose metadata NCA is `e`.
    fn package(&mut self, nsp: &Nsp, entries: &[Entry], e: &Entry) -> Res<()> {
        let meta = nsp.content_meta(e)?;
        let (title, version, kind) = (u64_at(&meta, 0), u32_at(&meta, 8), meta[12]);
        let addon = match kind {
            0x80 => false,
            0x82 => true,
            _ => {
                return Err(of(
                    &e.name,
                    format_args!(
                        "a content meta of type {}{kind:x}; only a game snapshot or a DLC is read",
                        if kind == 0 { "" } else { "0x" } // as C's %#x
                    ),
                ));
            }
        };
        let half = |at| usize::from(u16::from_le_bytes([meta[at], meta[at + 1]]));
        let (extended, count) = (half(14), half(16));
        // The records, and the digest behind them.
        if 0x20 + extended + 0x38 * count + 0x20 > meta.len() {
            return Err(of(&e.name, format_args!("the .cnmt is cut off")));
        }
        let mut romfs = None;
        for record in meta[0x20 + extended..].chunks_exact(0x38).take(count) {
            // A game's Program NCA, a DLC's Data NCA; the control NCA and the rest hold nothing the host reads.
            if record[0x36] != if addon { 2 } else { 1 } {
                continue;
            }
            let id = u128::from_be_bytes(*record[0x20..].first_chunk().unwrap());
            let name = format!("{id:032x}.nca");
            // As in a folder, the last of two entries of one name counts.
            let entry = entries.iter().rev().find(|e| e.name == name.as_bytes());
            let Some(entry) = entry else {
                return Err(why(format_args!("content {name} is not in the NSP")));
            };
            let nca = nsp.nca(entry)?;
            if nca.program != title {
                return Err(why(format_args!(
                    "{name}: program ID {:016X}, the record's is {title:016X}",
                    nca.program
                )));
            }
            for section in nca.sections {
                if let (Section::RomFs(at), None) = (section, romfs) {
                    romfs = Some(self.romfs(nsp, at)?);
                }
            }
        }
        if self.packages.len() == PACKAGES_MAX {
            return Err(why(format_args!("too many content metas")));
        }
        // The package's root has one child, the RomFS's root, which has no name of its own.
        let root = self.dir(b"")?;
        if let Some(id) = romfs {
            self.dirs[id as usize].name = self.name(b"romfs")?;
            self.dirs[root as usize].first = self.children.len() as u32;
            self.dirs[root as usize].count = 1;
            push_all(&mut self.children, &[Child::Dir(id)])?;
        }
        let romfs = romfs.unwrap_or(END);
        self.packages.push(Package {
            title,
            version,
            root,
            romfs,
            addon,
        });
        Ok(())
    }

    fn read(nsp: &Nsp) -> Res<Self> {
        let whole = Extent {
            off: 0,
            size: nsp.size,
        };
        let entries = nsp.pfs0(whole)?;
        let mut toc = Self::default();
        for e in entries.iter().filter(|e| e.name.ends_with(b".cnmt.nca")) {
            toc.package(nsp, &entries, e)?;
        }
        if toc.packages.is_empty() {
            return Err(why(format_args!(
                "no metadata NCA (*.cnmt.nca): not an NSP Box package"
            )));
        }
        Ok(toc)
    }

    fn pool_at(&self) -> usize {
        0x30 + 0x40 * self.packages.len()
            + 0x18 * self.dirs.len()
            + 0x50 * self.files.len()
            + 4 * self.children.len()
    }

    fn size(&self) -> usize {
        self.pool_at() + self.names.len()
    }

    /// The TOC into `out`, zeroed and of [`Self::size`].
    fn write(&self, out: &mut [u8]) {
        fn put<const N: usize>(rest: &mut &mut [u8], len: usize, fields: [(usize, &[u8]); N]) {
            let (record, after) = std::mem::take(rest).split_at_mut(len);
            for (at, bytes) in fields {
                record[at..at + bytes.len()].copy_from_slice(bytes);
            }
            *rest = after;
        }
        let long = |n: usize| (n as u64).to_le_bytes();
        let rest = &mut &mut *out;
        put(
            rest,
            0x30,
            [
                (0, b"TOC\x01"),
                (4, &(self.packages.len() as u32).to_le_bytes()),
                (8, &long(self.dirs.len())),
                (0x10, &long(self.files.len())),
                (0x18, &long(self.pool_at())),
                (0x20, &long(self.names.len())),
            ],
        );
        for p in &self.packages {
            let kind = match (p.addon, p.version) {
                (true, _) => 2,
                (false, 0) => 0,
                (false, _) => 1,
            };
            put(
                rest,
                0x40,
                [
                    (0, &p.title.to_le_bytes()),
                    (8, &p.root.to_le_bytes()),
                    (12, &END.to_le_bytes()),
                    (16, &p.romfs.to_le_bytes()),
                    (20, &p.version.to_le_bytes()),
                    // The kind, and flag 1 for an update without a base: a snapshot of a version is one.
                    (24, &[kind, u8::from(kind == 1)]),
                ],
            );
        }
        for d in &self.dirs {
            put(
                rest,
                0x18,
                [
                    (0, &d.name.off.to_le_bytes()),
                    (4, &d.name.len.to_le_bytes()),
                    (8, &d.first.to_le_bytes()),
                    (12, &d.count.to_le_bytes()),
                ],
            );
        }
        for f in &self.files {
            let size = f.at.size.to_le_bytes();
            put(
                rest,
                0x50,
                [
                    (0, &f.name.off.to_le_bytes()),
                    (4, &f.name.len.to_le_bytes()),
                    (8, &size),
                    (0x10, &f.at.off.to_le_bytes()),
                    (0x18, &size),
                ],
            );
        }
        for c in &self.children {
            let id = match *c {
                Child::Dir(i) => i,
                Child::File(i) => self.dirs.len() as u32 + i,
            };
            put(rest, 4, [(0, &id.to_le_bytes())]);
        }
        rest.copy_from_slice(&self.names);
    }
}

/// The TOC of an NSP of `size` bytes, and its packages. `read` fills a buffer from an offset, or answers false.
pub fn nsp_toc(size: u64, read: &dyn Fn(&mut [u8], u64) -> bool) -> Res<(Vec<u8>, u32)> {
    let toc = Toc::read(&Nsp { size, read })?;
    let mut out = Vec::new();
    out.try_reserve_exact(toc.size()).map_err(no_memory)?;
    out.resize(toc.size(), 0);
    toc.write(&mut out);
    Ok((out, toc.packages.len() as u32))
}

// [`nsp_toc`] for the comparison with the old C (tests/old_c/compare_nsp_toc.c); the host has no other use for it
/// Makes the TOC of `file` in memory from `alloc`, which the caller frees. False if the file is not such an NSP or cannot be read, with
/// the reason in `why` (cut off to fit `why_size` bytes with its 0).
///
/// # Safety
/// `file.read` must fill what it is given, `alloc` give memory as `malloc` does or null, `toc` be null or writable, and `why` be writable for `why_size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pn_hz_nsp_toc(
    file: &PnNspFile,
    alloc: unsafe extern "C" fn(size: usize) -> *mut c_void,
    toc: *mut PnNspToc,
    why: *mut c_char,
    why_size: usize,
) -> bool {
    if toc.is_null() {
        return false;
    }
    let read = |out: &mut [u8], off: u64| {
        let Ok(off) = i64::try_from(off) else {
            return false;
        };
        // SAFETY: the slice is writable for its length, and the function is as the contract says.
        unsafe { (file.read)(file.fd, out.as_mut_ptr().cast(), out.len(), off) != 0 }
    };
    let made = nsp_toc(file.size, &read).and_then(|(bytes, packages)| {
        // SAFETY: the contract.
        let data = unsafe { alloc(bytes.len()) }.cast::<u8>();
        if data.is_null() {
            return Err(no_memory(()));
        }
        // SAFETY: just allocated with that size; `toc` is non-null and writable per the contract.
        unsafe {
            data.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            toc.write(PnNspToc {
                data,
                size: bytes.len() as u64,
                packages,
            });
        }
        Ok(())
    });
    let Err(text) = made else {
        return true;
    };
    if why_size != 0 {
        let n = text.len().min(why_size - 1);
        // SAFETY: `why_size` bytes per contract, and n + 1 of them are written.
        unsafe {
            why.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
            why.add(n).write(0);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(b: &mut [u8], at: usize, bytes: &[u8]) {
        b[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn pfs0(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let names: Vec<u8> = files
            .iter()
            .flat_map(|f| [f.0.as_bytes(), b"\0"].concat())
            .collect();
        let mut out = b"PFS0".to_vec();
        out.extend((files.len() as u32).to_le_bytes());
        out.extend((names.len() as u32).to_le_bytes());
        out.extend([0; 4]);
        let (mut off, mut name) = (0u64, 0u32);
        for (n, data) in files {
            out.extend(off.to_le_bytes());
            out.extend((data.len() as u64).to_le_bytes());
            out.extend(name.to_le_bytes());
            out.extend([0; 4]);
            off += data.len() as u64;
            name += n.len() as u32 + 1;
        }
        out.extend(names);
        files.iter().for_each(|f| out.extend(&f.1));
        out
    }

    fn nca(content_type: u8, program: u64, romfs: bool, data: &[u8]) -> Vec<u8> {
        let mut b = vec![0; NCA_HEADER];
        set(&mut b, 0x200, b"NCA3");
        b[0x205] = content_type;
        set(&mut b, 0x210, &program.to_le_bytes());
        let blocks = data.len().div_ceil(512);
        set(&mut b, 0x240, &6u32.to_le_bytes());
        set(&mut b, 0x244, &(6 + blocks as u32).to_le_bytes());
        let extent = [0u64.to_le_bytes(), (data.len() as u64).to_le_bytes()].concat();
        if romfs {
            set(&mut b, 0x402, &[0, 3, 1]);
            set(&mut b, 0x408, b"IVFC");
            set(&mut b, 0x414, &7u32.to_le_bytes());
            set(&mut b, 0x418 + 24 * 5, &extent);
        } else {
            set(&mut b, 0x402, &[1, 2, 1]);
            set(&mut b, 0x440, &extent);
        }
        b.extend(data);
        b.resize(NCA_HEADER + blocks * 512, 0);
        b
    }

    /// Folder "b" with file "z", and files "c", "a" (empty) beside it, in that order.
    fn romfs() -> Vec<u8> {
        let words = |w: &[u32]| w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
        let dirs = [
            words(&[0, END, 0x18, 0, END, 0]),
            words(&[0, END, END, 0x48, END, 1]),
            b"b\0\0\0".to_vec(),
        ]
        .concat();
        let file = |next: u32, off: u64, size: u64, name: u8| {
            let mut f = words(&[0, next]);
            f.extend(off.to_le_bytes());
            f.extend(size.to_le_bytes());
            f.extend(words(&[END, 1]));
            f.extend([name, 0, 0, 0]);
            f
        };
        let files = [
            file(0x24, 0, 3, b'c'),
            file(END, 3, 0, b'a'),
            file(END, 3, 2, b'z'),
        ]
        .concat();
        let mut out = vec![0; 0x50];
        let mut at = 0x50u64;
        set(&mut out, 0, &0x50u64.to_le_bytes());
        for (field, len) in [(0x18, dirs.len()), (0x38, files.len())] {
            set(&mut out, field, &at.to_le_bytes());
            set(&mut out, field + 8, &(len as u64).to_le_bytes());
            at += len as u64;
        }
        set(&mut out, 0x48, &at.to_le_bytes());
        [out, dirs, files, b"abcde".to_vec()].concat()
    }

    const TITLE: u64 = 0x0100_ABCD_0000_1000;

    fn nsp(kind: u8, version: u32, romfs: Vec<u8>) -> Vec<u8> {
        packages(1, kind, version, romfs)
    }

    /// `count` metadata NCAs, all of the same content.
    fn packages(count: usize, kind: u8, version: u32, romfs: Vec<u8>) -> Vec<u8> {
        let mut meta = vec![0; 0x20 + 0x38 + 0x20];
        set(&mut meta, 0, &TITLE.to_le_bytes());
        set(&mut meta, 8, &version.to_le_bytes());
        meta[12] = kind;
        meta[16] = 1;
        set(&mut meta, 0x40, &[0xAB; 16]);
        meta[0x20 + 0x36] = if kind == 0x82 { 2 } else { 1 };
        let meta = nca(1, TITLE, false, &pfs0(&[("x.cnmt", meta)]));
        let name = format!("{}.nca", "ab".repeat(16));
        let mut files = vec![("m.cnmt.nca", meta); count];
        files.push((&name, nca(0, TITLE, true, &romfs)));
        pfs0(&files)
    }

    fn read(file: &[u8]) -> Res<(Vec<u8>, Toc)> {
        let nsp = Nsp {
            size: file.len() as u64,
            read: &|out, off| {
                out.copy_from_slice(&file[off as usize..][..out.len()]);
                true
            },
        };
        let toc = Toc::read(&nsp)?;
        let mut out = vec![0; toc.size()];
        toc.write(&mut out);
        Ok((out, toc))
    }

    fn refused(file: &[u8]) -> String {
        String::from_utf8(read(file).err().expect("taken")).unwrap()
    }

    #[test]
    fn a_game_becomes_one_package_with_its_files_as_extents() {
        let file = nsp(0x80, 0x10000, romfs());
        let (out, toc) = read(&file).unwrap();
        assert_eq!(&out[..8], b"TOC\x01\x01\0\0\0");
        assert_eq!(u64_at(&out, 0x30), TITLE);
        assert_eq!(out[0x48..0x4a], [1, 1], "an update without a base");
        let names = |d: &Dir| {
            let children = &toc.children[d.first as usize..][..d.count as usize];
            let name = |c: &Child| match *c {
                Child::Dir(i) => toc.dirs[i as usize].name,
                Child::File(i) => toc.files[i as usize].name,
            };
            let all = children.iter().map(|c| toc.named(name(c)));
            String::from_utf8(all.collect::<Vec<_>>().join(&b' ')).unwrap()
        };
        assert_eq!(names(&toc.dirs[toc.packages[0].root as usize]), "romfs");
        assert_eq!(names(&toc.dirs[toc.packages[0].romfs as usize]), "a b c");
        let data = |name: &[u8]| {
            let f = toc.files.iter().find(|f| toc.named(f.name) == name);
            let at = f.unwrap().at;
            &file[at.off as usize..][..at.size as usize]
        };
        assert_eq!((data(b"c"), data(b"z")), (&b"abc"[..], &b"de"[..]));
        assert!(toc.files.iter().any(|f| f.at == Extent::default()), "a");
        // A file's ID comes after the folders'.
        let ids = toc.pool_at() - 4 * toc.children.len();
        assert_eq!(u32_at(&out, ids), toc.dirs.len() as u32, "b/z");
    }

    #[test]
    fn a_dlc_is_an_add_on_and_version_0_the_base() {
        assert_eq!(read(&nsp(0x82, 7, romfs())).unwrap().0[0x48..0x4a], [2, 0]);
        assert_eq!(read(&nsp(0x80, 0, romfs())).unwrap().0[0x48..0x4a], [0, 0]);
        assert!(refused(&nsp(0x81, 0, romfs())).contains("type 0x81"));
    }

    #[test]
    fn tables_that_lead_back_into_themselves_end() {
        let mut dir = romfs();
        set(&mut dir, 0x50 + 0x18 + 4, &0x18u32.to_le_bytes());
        assert_eq!(refused(&nsp(0x80, 0, dir)), "bad or cyclic RomFS directory");
        let mut inside = romfs();
        set(&mut inside, 0x50 + 0x18 + 8, &0x18u32.to_le_bytes());
        assert_eq!(
            refused(&nsp(0x80, 0, inside)),
            "bad or cyclic RomFS directory"
        );
        let mut file = romfs();
        set(&mut file, 0x50 + 0x34 + 4, &0u32.to_le_bytes());
        assert_eq!(refused(&nsp(0x80, 0, file)), "bad or cyclic RomFS file");
    }

    #[test]
    fn folders_nest_as_deep_as_the_limit() {
        // The root and `depth` folders, each in the one before.
        let nested = |depth: u32| {
            let mut dirs = Vec::new();
            for i in 0..=depth {
                let child = if i < depth { 0x18 * (i + 1) } else { END };
                for word in [0, END, child, END, END, 0] {
                    dirs.extend(word.to_le_bytes());
                }
            }
            let end = 0x50 + dirs.len() as u64;
            let mut out = vec![0; 0x50];
            for (field, value) in [
                (0, 0x50),
                (0x18, 0x50),
                (0x20, dirs.len() as u64),
                (0x38, end),
                (0x48, end),
            ] {
                set(&mut out, field, &value.to_le_bytes());
            }
            out.extend(dirs);
            nsp(0x80, 0, out)
        };
        // The 255 folders, the RomFS's root and the package's.
        assert_eq!(read(&nested(255)).unwrap().1.dirs.len(), 257);
        assert_eq!(refused(&nested(256)), "RomFS nested too deep");
    }

    #[test]
    fn a_file_has_up_to_64_packages() {
        let full = packages(64, 0x80, 0, romfs());
        assert_eq!(read(&full).unwrap().1.packages.len(), 64);
        let more = packages(65, 0x80, 0, romfs());
        assert_eq!(refused(&more), "too many content metas");
    }

    #[test]
    fn no_damage_reads_outside_the_file() {
        let whole = nsp(0x80, 0, romfs());
        for cut in 0..whole.len() {
            let _ = read(&whole[..cut]);
        }
        // Every byte of the headers and tables, to values that make offsets wrong.
        for at in 0..whole.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut bad = whole.clone();
                bad[at] = value;
                let _ = read(&bad);
            }
        }
    }

    #[test]
    fn an_encrypted_nca_is_refused_by_name() {
        let mut file = nsp(0x80, 0, romfs());
        let at = file.windows(4).position(|w| w == b"NCA3").unwrap();
        file[at] = b'X';
        assert!(refused(&file).starts_with("m.cnmt.nca: no plain NCA3 header"));
        assert_eq!(refused(b"PFS1"), "not a plaintext PFS0");
        assert!(refused(&pfs0(&[])).starts_with("no metadata NCA"));
    }

    #[test]
    fn the_reason_fits_its_room() {
        unsafe extern "C" fn nothing(_: c_int, _: *mut c_void, _: usize, _: i64) -> c_int {
            0
        }
        unsafe extern "C" fn none(_: usize) -> *mut c_void {
            std::ptr::null_mut()
        }
        let file = PnNspFile {
            fd: -1,
            size: 100,
            read: nothing,
        };
        let mut toc = PnNspToc {
            data: std::ptr::null_mut(),
            size: 0,
            packages: 0,
        };
        let mut text = [0x7f; 8];
        // SAFETY: eight bytes, of which it may use six.
        let ok = unsafe { pn_hz_nsp_toc(&file, none, &mut toc, text.as_mut_ptr(), 6) };
        assert!(!ok && toc.data.is_null());
        assert_eq!(text.map(|c| c as u8), *b"not a\0\x7f\x7f");
    }
}
