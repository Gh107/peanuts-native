// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Port of igawa6's engine/host/nup_image.h.
//! One package of a `.nup` file (`peanuts-docs/development/android/NUP.md`) or of a plaintext NSP as a RomFS image: the host (`host_os/fs/image.rs`)
//! and the companion (`rt-companion` `nup.rs`) look names up in its index as in any other image's. A raw file is read with `pread`. A compressed one
//! is decompressed whole when it is opened and pinned until it is closed, then kept in a least recently used cache; a large one goes to an unlinked
//! temporary file that is mapped read-only, outside the cache's budget.
//!
//! The file is a player's, so nothing in it is trusted. Reasons are bytes, as names in them may be no UTF-8.
//!
//! The host passes what it has of its platform and zstd ([`Platform`]), so that this file links without either.

use std::ffi::{CStr, OsStr, c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::nsp_toc::{nsp_toc, u32_at, u64_at};
use super::romfs_image::{
    Image, Item, Memory, descriptor, number, plain, romfs_image_read, set_errno,
};

const ENOMEM: c_int = 12;
const EINVAL: c_int = 22;
const EIO: c_int = 5;
const ENOTSUP: c_int = if cfg!(target_vendor = "apple") {
    45
} else {
    95
};
/// `IMG_ENT_ZSTD`: `a` of the entry is the file's index in [`Aux::files`].
const ZSTD: u8 = 4;
/// `NUP_NONE`: the package has no such folder.
const NONE: u32 = u32::MAX;
/// The most bytes of a spec's file part and of its selector, with their 0.
const FILE_MAX: usize = 1100;
const SELECTOR_MAX: usize = 128;
const PACKAGE: usize = 0x40;
const DIR: usize = 0x18;
const FILE: usize = 0x50;

/// errno, and why.
#[derive(Debug)]
pub(crate) struct Error(pub(crate) c_int, pub(crate) Vec<u8>);
pub(crate) type Res<T> = Result<T, Error>;

fn invalid(why: impl Into<Vec<u8>>) -> Error {
    Error(EINVAL, why.into())
}
fn no_memory<E>(_: E) -> Error {
    Error(ENOMEM, b"out of memory".to_vec())
}
fn last_errno() -> c_int {
    io::Error::last_os_error().raw_os_error().unwrap_or(EIO)
}
fn log(line: &str) {
    // One write, so that C's lines do not land in the middle of it
    let _ = io::stderr().write_all(format!("[dm] {line}\n").as_bytes());
}
fn mib(size: u64) -> u64 {
    size >> 20
}

#[repr(C)]
pub(crate) struct InBuffer {
    src: *const c_void,
    size: usize,
    pos: usize,
}
#[repr(C)]
pub(crate) struct OutBuffer {
    dst: *mut c_void,
    size: usize,
    pos: usize,
}
/// `nup_zstd` of `nup_image.h`: zstd's decompressor.
#[repr(C)]
pub(crate) struct Zstd {
    pub(crate) decompress: unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize,
    pub(crate) is_error: unsafe extern "C" fn(usize) -> u32,
    pub(crate) error_name: unsafe extern "C" fn(usize) -> *const c_char,
    pub(crate) new_stream: unsafe extern "C" fn() -> *mut c_void,
    pub(crate) free_stream: unsafe extern "C" fn(*mut c_void) -> usize,
    pub(crate) stream: unsafe extern "C" fn(*mut c_void, *mut OutBuffer, *mut InBuffer) -> usize,
}
impl Zstd {
    /// What zstd says `code` is, or None for a size.
    fn error(&self, code: usize) -> Option<&'static str> {
        // SAFETY: any code may be asked about; the names are static ASCII.
        unsafe {
            ((self.is_error)(code) != 0).then(|| {
                CStr::from_ptr((self.error_name)(code))
                    .to_str()
                    .unwrap_or("?")
            })
        }
    }
}

/// `nup_platform` of `nup_image.h`.
#[repr(C)]
pub(crate) struct Platform {
    pub(crate) sha256: unsafe extern "C" fn(*const c_void, usize, *mut u8),
    /// Null in a host without a decompressor: raw files read, a compressed one does not open.
    pub(crate) zstd: Option<&'static Zstd>,
    /// The bytes the cache of closed files may hold.
    pub(crate) budget: u64,
    /// Files of this size and more go to a temporary file; 0: none.
    pub(crate) disk_min: u64,
    /// Where: `TMPDIR`, or null.
    pub(crate) temp: *const c_char,
}

// ---------- The spec ----------

/// `<file>.nup[:<selector>[/romfs]]`, also .nsp and .nx: the file and the selector.
fn split(spec: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = spec.iter().enumerate().rfind(|&(at, &b)| {
        b == b':'
            && [b".nup".as_slice(), b".nsp", b".nx"]
                .iter()
                .any(|ext| spec[..at].ends_with(ext))
    });
    let Some((at, _)) = colon else {
        return (spec.ends_with(b".nup") || spec.ends_with(b".nsp") || spec.ends_with(b".nx"))
            .then_some((spec, b""));
    };
    let mut selector = &spec[at + 1..];
    while let Some(rest) = selector.strip_suffix(b"/") {
        selector = rest;
    }
    Some((
        &spec[..at],
        selector.strip_suffix(b"/romfs").unwrap_or(selector),
    ))
}
/// [`split`], when both parts fit `file` and `selector` bytes with their 0.
fn split_fit(spec: &[u8], file: usize, selector: usize) -> Option<(&[u8], &[u8])> {
    let (f, s) = split(spec)?;
    // The selector is measured as it is written
    let written = spec.len().saturating_sub(f.len() + 1);
    (f.len() < file && (written == 0 || written < selector)).then_some((f, s))
}

/// The file a spec names, by its path or as `fd:<n>/<name>`: a duplicate of that descriptor.
fn open_file(file: &[u8]) -> io::Result<File> {
    match descriptor(file) {
        // SAFETY: borrowed only for the duplication, which fails if it is not open.
        Some(fd) => unsafe { BorrowedFd::borrow_raw(fd) }
            .try_clone_to_owned()
            .map(File::from),
        None => File::open(OsStr::from_bytes(file)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    /// The highest update, else the base.
    Newest,
    Base,
    Update(u32),
    /// An add-on by its title ID.
    AddOn(u64),
    /// An add-on by its number, the title ID's low 12 bits.
    Aoc(u64),
}
/// The package a selector names, and the program of a multi-program application.
fn want(selector: &[u8]) -> Res<(Want, u32, &[u8])> {
    let quoted = |before: &str, after: &str| {
        invalid([before.as_bytes(), b" \"", selector, b"\"", after.as_bytes()].concat())
    };
    let (program, selector) = match selector.strip_prefix(b"program/") {
        None => (0, selector),
        Some(rest) => {
            let slash = rest.iter().position(|&b| b == b'/');
            let program = slash
                .and_then(|n| number(&rest[..n]))
                .filter(|n| (1..=15).contains(n))
                .ok_or_else(|| quoted("bad program in selector", ""))?;
            let rest = &rest[slash.unwrap_or(0) + 1..];
            if rest != b"base" && !rest.starts_with(b"update/") {
                return Err(invalid(
                    [
                        b"program selector \"",
                        rest,
                        b"\" names no base or update".as_slice(),
                    ]
                    .concat(),
                ));
            }
            (program, rest)
        }
    };
    let want = if selector.is_empty() {
        Some(Want::Newest)
    } else if selector == b"base" {
        Some(Want::Base)
    } else if let Some(version) = selector.strip_prefix(b"update/") {
        number(version).map(Want::Update)
    } else if let Some(title) = selector.strip_prefix(b"addon/") {
        (title.len() == 16 && title.iter().all(u8::is_ascii_hexdigit)).then(|| {
            Want::AddOn(title.iter().fold(0, |id, &c| {
                id << 4 | u64::from((c as char).to_digit(16).unwrap_or(0))
            }))
        })
    } else {
        selector
            .strip_prefix(b"aoc/")
            .and_then(number)
            .map(Want::Aoc)
    };
    let want = want.ok_or_else(|| {
        invalid(
            [
                b"unknown selector \"",
                selector,
                b"\" (base, update/<version> or addon/<title ID>)".as_slice(),
            ]
            .concat(),
        )
    })?;
    Ok((want, program, selector))
}

// ---------- The table of contents ----------

/// Where a compressed file is in the container, and its size decompressed.
#[derive(Clone, Copy)]
struct Stored {
    off: u64,
    len: u64,
    size: u64,
}

/// The TOC, its regions checked against its size.
struct Toc<'a> {
    b: &'a [u8],
    packages: usize,
    dirs: usize,
    nodes: usize,
    files_at: usize,
    kids_at: usize,
    kids: usize,
    names: &'a [u8],
    /// Files' extents lie in `blob..end`, at a multiple of 16 unless the container is an NSP.
    blob: u64,
    end: u64,
    nsp: bool,
}
impl<'a> Toc<'a> {
    fn new(b: &'a [u8], packages: u32, blob: u64, end: u64, nsp: bool) -> Res<Self> {
        if &b[..4] != b"TOC\x01" || u32_at(b, 4) != packages {
            return Err(invalid("bad TOC header"));
        }
        let size = b.len() as u64;
        let [dirs, files, names_at, names] = [8, 0x10, 0x18, 0x20].map(|at| u64_at(b, at));
        if dirs > size / DIR as u64 || files > size / FILE as u64 {
            return Err(invalid("bad TOC counts"));
        }
        let dirs_at = 0x30 + PACKAGE as u64 * u64::from(packages);
        let files_at = dirs_at + DIR as u64 * dirs;
        let kids_at = files_at + FILE as u64 * files;
        if names_at < kids_at || names_at > size || names > size - names_at {
            return Err(invalid("TOC regions out of bounds"));
        }
        Ok(Self {
            b,
            packages: packages as usize,
            dirs: dirs as usize,
            nodes: (dirs + files) as usize,
            files_at: files_at as usize,
            kids_at: kids_at as usize,
            // The children run up to the names (SPEC §3)
            kids: ((names_at - kids_at) / 4) as usize,
            names: &b[names_at as usize..][..names as usize],
            blob,
            end,
            nsp,
        })
    }
    fn package(&self, i: usize) -> &'a [u8] {
        &self.b[0x30 + PACKAGE * i..][..PACKAGE]
    }
    fn dir(&self, id: usize) -> &'a [u8] {
        &self.b[0x30 + PACKAGE * self.packages + DIR * id..][..DIR]
    }

    /// The RomFS folder of the package asked for.
    fn root(&self, want: Want, program: u32) -> Res<Option<usize>> {
        let id = |p: &[u8]| u64_at(p, 0);
        // The file's own program, the lowest among its base and update packages: a .nup of one program alone reads as a game
        let own = (0..self.packages)
            .map(|i| self.package(i))
            .filter(|p| p[0x18] < 2)
            .map(|p| id(p) as u32 & 0xF)
            .min();
        let mut pick: Option<&[u8]> = None;
        for i in 0..self.packages {
            let p = self.package(i);
            let (kind, version) = (p[0x18], u32_at(p, 0x14));
            if kind >= 5 {
                return Err(invalid(format!("package {i}: unknown kind {kind}")));
            }
            let of = id(p) as u32 & 0xF;
            let of = if Some(of) == own { 0 } else { of };
            if u32_at(p, 0x10) == NONE || (kind < 2 && of != program) {
                continue;
            }
            let found = match want {
                Want::Newest => {
                    let better = match (kind, pick) {
                        (1, Some(q)) => q[0x18] != 1 || version > u32_at(q, 0x14),
                        (0 | 1, None) => true,
                        _ => false,
                    };
                    if better {
                        pick = Some(p);
                    }
                    false
                }
                Want::Base => kind == 0,
                Want::Update(v) => kind == 1 && version == v,
                Want::AddOn(title) => kind == 2 && id(p) == title,
                Want::Aoc(number) => kind == 2 && id(p) & 0xFFF == number,
            };
            if found {
                pick = Some(p);
                break;
            }
        }
        let Some(p) = pick else {
            return Ok(None);
        };
        let root = u32_at(p, 0x10) as usize;
        if root >= self.dirs {
            return Err(invalid("package romfs_dir out of range"));
        }
        Ok(Some(root))
    }

    /// A folder's tree breadth first: each folder's children are one run of entries, sorted by name (`romfs_image.rs`).
    fn tree(&self, root: usize) -> Res<Tree> {
        // A folder comes once, a file as often as folders name it: the most entries there can be, before they take memory
        let counts = (0..self.dirs).map(|d| u64::from(u32_at(self.dir(d), 12)));
        let most: u64 = counts.filter(|&n| n <= self.kids as u64).sum();
        if most >= u32::MAX.into() {
            return Err(invalid("too many entries"));
        }
        let mut tree = Tree::default();
        let mut seen = Vec::new();
        seen.try_reserve_exact(self.dirs).map_err(no_memory)?;
        seen.resize(self.dirs, false);
        // Folders to go through, each with the entry it became. None comes twice
        let mut queue = Vec::new();
        queue.try_reserve_exact(self.dirs).map_err(no_memory)?;
        queue.push((root, 0));
        seen[root] = true;
        tree.add(Item::default(), b"")?;
        let mut done = 0;
        while let Some(&(dir, entry)) = queue.get(done) {
            done += 1;
            let d = self.dir(dir);
            let (first, count) = (u32_at(d, 8) as usize, u32_at(d, 12) as usize);
            if first > self.kids || count > self.kids - first {
                return Err(invalid("a directory's children are out of range"));
            }
            tree.items[entry].a = tree.items.len() as u64;
            tree.items[entry].b = count as u64;
            let mut before: Option<&[u8]> = None;
            for kid in first..first + count {
                let id = u32_at(self.b, self.kids_at + 4 * kid) as usize;
                if id >= self.nodes {
                    return Err(invalid("a child node id is out of range"));
                }
                let file = id.checked_sub(self.dirs);
                let r = file.map_or_else(
                    || self.dir(id),
                    |f| &self.b[self.files_at + FILE * f..][..FILE],
                );
                let (at, len) = (u32_at(r, 0) as usize, u32_at(r, 4) as usize);
                let name = (1..=0x300)
                    .contains(&len)
                    .then(|| self.names.get(at..at + len))
                    .flatten()
                    .ok_or_else(|| invalid("a name is out of range"))?;
                if !plain(name) {
                    return Err(invalid("a name is not a plain file name"));
                }
                if before.is_some_and(|b| b >= name) {
                    return Err(invalid(
                        "children are not sorted by name (or repeat a name)",
                    ));
                }
                before = Some(name);
                let item = if file.is_some() {
                    self.file(r, &mut tree.files)?
                } else {
                    if std::mem::replace(&mut seen[id], true) {
                        return Err(invalid("a directory is reached twice"));
                    }
                    queue.push((id, tree.items.len()));
                    Item::default()
                };
                tree.add(item, name)?;
            }
        }
        Ok(tree)
    }

    fn file(&self, r: &[u8], compressed: &mut Vec<Stored>) -> Res<Item> {
        let [size, off, len] = [8, 0x10, 0x18].map(|at| u64_at(r, at));
        let codec = r[0x40];
        if codec > 1 {
            return Err(invalid(format!("unknown codec {codec}")));
        }
        if size != 0
            && (off < self.blob
                || (off % 16 != 0 && !self.nsp)
                || off > self.end
                || len > self.end - off)
        {
            return Err(invalid("a file's extent is out of bounds"));
        }
        let mut item = Item {
            a: off,
            b: size,
            kind: 1,
            ..Item::default()
        };
        if codec == 0 {
            if len != size {
                return Err(invalid("a raw file's extent is not its size"));
            }
            return Ok(item);
        }
        if len == 0 {
            return Err(invalid("an empty zstd extent"));
        }
        item.a = compressed.len() as u64;
        item.flags = ZSTD;
        compressed.try_reserve(1).map_err(no_memory)?;
        compressed.push(Stored { off, len, size });
        Ok(item)
    }
}

#[derive(Default)]
struct Tree {
    items: Vec<Item>,
    names: Vec<u8>,
    files: Vec<Stored>,
}
impl Tree {
    fn add(&mut self, mut item: Item, name: &[u8]) -> Res<()> {
        let at = u32::try_from(self.names.len()).map_err(|_| invalid("too many names"))?;
        item.name = at;
        item.len = name.len() as u16;
        self.items.try_reserve(1).map_err(no_memory)?;
        self.names.try_reserve(name.len()).map_err(no_memory)?;
        self.items.push(item);
        self.names.extend_from_slice(name);
        Ok(())
    }
}

fn zeroed(size: usize) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(size).ok()?;
    v.resize(size, 0);
    Some(v)
}

// The standalone image tests link this module without Cargo. Resolve the
// same Rust reader as the launcher only when a file starts with NXAR.
pub(crate) const NX: u8 = 64;
type ReadView = unsafe extern "C" fn(*const c_void, u64, *mut u8, usize) -> c_int;
type CloseView = unsafe extern "C" fn(*const c_void);
struct Nx {
    lib: *mut c_void,
    view: *const c_void,
    read: ReadView,
    close: CloseView,
    size: u64,
}

// SAFETY: pn_nx_read borrows an immutable view and uses positional reads.
// The image retains both the view and its library until the last user drops it.
unsafe impl Send for Nx {}
unsafe impl Sync for Nx {}

#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

impl Drop for Nx {
    fn drop(&mut self) {
        // SAFETY: both handles were acquired together and are released once, in order.
        unsafe {
            (self.close)(self.view);
            dlclose(self.lib);
        }
    }
}

impl Nx {
    fn open(file: &File, head: &mut [u8]) -> io::Result<Option<Self>> {
        if !head.starts_with(b"NXAR") {
            return Ok(None);
        }
        let path = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        let mut why = [0; 512];
        let mut size = 0;
        // SAFETY: signatures match nx-romfs/src/nx/ffi.rs. All symbol names are terminated.
        let nx = unsafe {
            let lib = dlopen(c"libnx_romfs.so".as_ptr(), 2); // RTLD_NOW
            if lib.is_null() {
                return Err(io::Error::other("NX reader unavailable"));
            }
            let open = dlsym(lib, c"pn_nx_open".as_ptr());
            let read = dlsym(lib, c"pn_nx_read".as_ptr());
            let close = dlsym(lib, c"pn_nx_close".as_ptr());
            if open.is_null() || read.is_null() || close.is_null() {
                dlclose(lib);
                return Err(io::Error::other("incompatible NX reader"));
            }
            let open: unsafe extern "C" fn(
                *const c_char,
                *mut u64,
                *mut c_char,
                usize,
            ) -> *const c_void = std::mem::transmute(open);
            let view = open(path.as_ptr(), &mut size, why.as_mut_ptr(), why.len());
            if view.is_null() {
                dlclose(lib);
                return Err(io::Error::other(
                    CStr::from_ptr(why.as_ptr()).to_string_lossy().into_owned(),
                ));
            }
            Self {
                lib,
                view,
                size,
                read: std::mem::transmute::<*mut c_void, ReadView>(read),
                close: std::mem::transmute::<*mut c_void, CloseView>(close),
            }
        };
        read_package(file, Some(&nx), head, 0)?;
        Ok(Some(nx))
    }
}

fn read_package(file: &File, nx: Option<&Nx>, dst: &mut [u8], off: u64) -> io::Result<()> {
    let Some(nx) = nx else {
        return file.read_exact_at(dst, off);
    };
    // SAFETY: the view is live and dst is writable for its declared length.
    if unsafe { (nx.read)(nx.view, off, dst.as_mut_ptr(), dst.len()) } != 1 {
        return Err(io::Error::other("cannot read NX block"));
    }
    Ok(())
}

/// # Safety
/// The caller holds a live NX image and supplies len writable bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_nx_read(
    image: *const Image,
    off: u64,
    dst: *mut c_void,
    len: usize,
) -> c_int {
    // SAFETY: the host holds the image for the duration of this call.
    let aux = unsafe { &*(*image).aux.cast::<Aux>() };
    let Some(nx) = &aux.nx else {
        set_errno(EIO);
        return 0;
    };
    // A failed pread carries its errno through the section and FFI layers.
    // An integrity failure must never reuse an earlier EFAULT.
    let result = unsafe { (nx.read)(nx.view, off, dst.cast(), len) };
    if result == 1 {
        return 1;
    }
    set_errno(if result < 0 { -result } else { EIO });
    0
}

pub(crate) fn open(spec: &[u8], platform: &Platform) -> Res<*mut Image> {
    let (path, selector) =
        split_fit(spec, FILE_MAX, SELECTOR_MAX).ok_or_else(|| invalid("not a package path"))?;
    let file = open_file(path).map_err(|e| {
        Error(
            e.raw_os_error().unwrap_or(EINVAL),
            [b"cannot open ", path].concat(),
        )
    })?;
    let unread = |what: &str, e: io::Error| Error(e.raw_os_error().unwrap_or(EINVAL), what.into());
    let mut head = [0; 0x80];
    let physical = file
        .metadata()
        .and_then(|m| {
            if !m.is_file() {
                return Err(io::Error::from_raw_os_error(EINVAL));
            }
            file.read_exact_at(&mut head, 0).map(|()| m.len())
        })
        .map_err(|e| unread("cannot read the superblock (not a file?)", e))?;
    let nx = Nx::open(&file, &mut head)
        .map_err(|e| invalid(format!("cannot read the superblock: {e}")))?;
    let end = nx.as_ref().map_or(physical, |view| view.size);

    // A plaintext NSP: its TOC is made from it, its files are extents of it at any alignment
    let nsp = head.starts_with(b"PFS0");
    let (toc, packages, blob) = if nsp {
        let read = |out: &mut [u8], off| file.read_exact_at(out, off).is_ok();
        let (toc, packages) = nsp_toc(end, &read).map_err(invalid)?;
        (toc, packages, 0)
    } else {
        if !head.starts_with(b"NUP\x01") {
            return Err(invalid("not a NUP file (magic)"));
        }
        let head_size = u64::from(u16::from_le_bytes([head[4], head[5]]));
        let [at, size, blob, whole] = [8, 0x10, 0x38, 0x40].map(|at| u64_at(&head, at));
        let (packages, flags) = (u32_at(&head, 0x48), u32_at(&head, 0x4C));
        if head_size < 0x80
            || at != head_size
            || blob % 16 != 0
            || !(0x30..=1 << 31).contains(&size)
            || blob < at + size
            || whole != end
        {
            return Err(invalid(
                "superblock sizes do not match the file (copied in part?)",
            ));
        }
        if flags != 0 {
            return Err(invalid(format!("unknown superblock flags {flags:#x}")));
        }
        if packages == 0 {
            return Err(invalid("no packages"));
        }
        // Before that much memory is filled
        if at + size > end {
            return Err(invalid("cannot read the TOC"));
        }
        let mut toc = zeroed(size as usize)
            .ok_or_else(|| Error(ENOMEM, b"out of memory for the TOC".to_vec()))?;
        read_package(&file, nx.as_ref(), &mut toc, at)
            .map_err(|e| unread("cannot read the TOC", e))?;
        let mut hash = [0; 32];
        // SAFETY: reads the TOC and writes 32 bytes.
        unsafe { (platform.sha256)(toc.as_ptr().cast(), toc.len(), hash.as_mut_ptr()) };
        if hash != head[0x18..0x38] {
            return Err(invalid("the TOC's SHA-256 does not match (a damaged file)"));
        }
        (toc, packages, blob)
    };
    let toc = Toc::new(&toc, packages, blob, end, nsp)?;
    let (want, program, selector) = want(selector)?;
    let root = toc.root(want, program)?.ok_or_else(|| {
        let what = if selector.is_empty() {
            b"(update or base)"
        } else {
            selector
        };
        invalid([b"no package ", what, b" with a RomFS"].concat())
    })?;
    let mut tree = toc.tree(root)?;
    if nx.is_some() {
        if !tree.files.is_empty() {
            return Err(invalid("unexpected compressed file in an NX view"));
        }
        for item in &mut tree.items {
            if item.kind == 1 {
                item.flags = NX;
            }
        }
    }
    let mut aux = Aux::new(path, selector, tree.files, platform)?;
    aux.nx = nx;
    let count = tree.items.len();
    let mut index = Memory::new(count * size_of::<Item>() + tree.names.len()).map_err(no_memory)?;
    let (items, names) = index.bytes().split_at_mut(count * size_of::<Item>());
    // SAFETY: an entry is bytes without padding, and both have the size of `count` entries.
    unsafe {
        items
            .as_mut_ptr()
            .copy_from_nonoverlapping(tree.items.as_ptr().cast(), items.len());
    }
    names.copy_from_slice(&tree.names);
    let image = Image::new(file, index, count, 0).map_err(no_memory)?;
    // SAFETY: the new image, which nobody else has. It frees the box with itself.
    unsafe {
        (*image).aux = Box::into_raw(Box::new(aux)).cast();
        (*image).release = Some(release);
    }
    Ok(image)
}

// ---------- The compressed files ----------

/// A file's bytes, decompressed.
enum Bytes {
    Heap(Vec<u8>),
    Mapped(Map),
}
impl Bytes {
    fn as_ptr(&self) -> *const u8 {
        match self {
            Self::Heap(v) => v.as_ptr(),
            Self::Mapped(m) => m.0.cast(),
        }
    }
}
struct Map(*mut c_void, usize);
// SAFETY: read-only pages, which any thread may read and unmap.
unsafe impl Send for Map {}
impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: this mapping, which nobody has any more.
        unsafe { munmap(self.0, self.1) };
    }
}

#[derive(Default)]
struct Slot {
    bytes: Option<Bytes>,
    /// Opens that hold `bytes`.
    pins: u32,
    /// A thread is decompressing it; the others wait on [`Aux::loaded`].
    loading: bool,
    used: u64,
}
struct Slots {
    clock: u64,
    of: Vec<Slot>,
}

/// An image's compressed files and their cache. It begins as `nup_aux` of `nup_image.h` does.
#[repr(C)]
pub(crate) struct Aux {
    pub(crate) count: u64,
    pub(crate) budget: u64,
    /// The cache's bytes, pinned ones too. Written under the lock, as `decoded` is.
    held: AtomicU64,
    decoded: AtomicU64,
    /// `<file> package <selector>`, for messages.
    pub(crate) what: [u8; 160],
    nx: Option<Nx>,
    files: Vec<Stored>,
    zstd: Option<&'static Zstd>,
    disk_min: u64,
    temp: Vec<u8>,
    slots: Mutex<Slots>,
    loaded: Condvar,
}
impl Aux {
    fn new(path: &[u8], selector: &[u8], files: Vec<Stored>, platform: &Platform) -> Res<Self> {
        let leaf = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
        let selector = if selector.is_empty() {
            b"(newest)"
        } else {
            selector
        };
        let text = [leaf, b" package ", selector].concat();
        let mut what = [0; 160];
        let n = text.len().min(what.len() - 1);
        what[..n].copy_from_slice(&text[..n]);
        let mut of = Vec::new();
        of.try_reserve_exact(files.len()).map_err(no_memory)?;
        of.resize_with(files.len(), Slot::default);
        let temp = if platform.temp.is_null() {
            c""
        } else {
            // SAFETY: a C string.
            unsafe { CStr::from_ptr(platform.temp) }
        };
        Ok(Self {
            count: files.len() as u64,
            budget: platform.budget,
            held: AtomicU64::new(0),
            decoded: AtomicU64::new(0),
            what,
            nx: None,
            files,
            zstd: platform.zstd,
            disk_min: platform.disk_min,
            temp: if temp.is_empty() { c"/tmp" } else { temp }
                .to_bytes()
                .to_vec(),
            slots: Mutex::new(Slots { clock: 0, of }),
            loaded: Condvar::new(),
        })
    }
    fn what(&self) -> std::borrow::Cow<'_, str> {
        let text = CStr::from_bytes_until_nul(&self.what).unwrap_or_default();
        text.to_string_lossy()
    }
    fn slots(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Frees files that no open holds, the one unused longest first, until the cache fits its budget.
    fn trim(&self, slots: &mut Slots) {
        while self.held.load(Relaxed) > self.budget {
            let idle = slots.of.iter_mut().enumerate().filter(|(_, s)| {
                s.pins == 0 && !s.loading && matches!(s.bytes, Some(Bytes::Heap(_)))
            });
            let Some((i, oldest)) = idle.min_by_key(|(_, s)| s.used) else {
                return;
            };
            oldest.bytes = None;
            self.held.fetch_sub(self.files[i].size, Relaxed);
        }
    }

    /// The decompressed bytes of file `i`, pinned until [`Aux::unpin`]. Callers at the same time share one decompression.
    pub(crate) fn pin(&self, fd: c_int, i: usize) -> Res<*const u8> {
        let mut slots = self.slots();
        while slots.of[i].loading {
            slots = self
                .loaded
                .wait(slots)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let made = slots.of[i].bytes.is_none();
        if made {
            slots.of[i].loading = true;
            drop(slots);
            let bytes = self.decompress(fd, self.files[i]);
            slots = self.slots();
            slots.of[i].loading = false;
            self.loaded.notify_all();
            let bytes = bytes?;
            if matches!(bytes, Bytes::Heap(_)) {
                self.held.fetch_add(self.files[i].size, Relaxed);
            }
            slots.of[i].bytes = Some(bytes);
            let decoded = self.decoded.fetch_add(1, Relaxed) + 1;
            if decoded % 256 == 0 {
                log(&format!(
                    "fs NUP: {decoded} decompressions of the {} compressed files of {} so far (a file the cache gave up is decompressed again at its next open)",
                    self.count,
                    self.what()
                ));
            }
        }
        slots.clock += 1;
        let used = slots.clock;
        let slot = &mut slots.of[i];
        slot.pins += 1;
        slot.used = used;
        let p = slot.bytes.as_ref().map_or(null(), Bytes::as_ptr);
        if made {
            self.trim(&mut slots);
        }
        Ok(p)
    }
    pub(crate) fn unpin(&self, i: usize) {
        let mut slots = self.slots();
        slots.of[i].pins = slots.of[i].pins.saturating_sub(1);
        self.trim(&mut slots);
    }

    fn decompress(&self, fd: c_int, file: Stored) -> Res<Bytes> {
        let Some(zstd) = self.zstd else {
            return Err(Error(
                ENOTSUP,
                b"this host is built without a zstd decompressor (DM_NUP_ZSTD)".to_vec(),
            ));
        };
        if self.disk_min != 0 && file.size >= self.disk_min {
            let start = Instant::now();
            if let Some(map) = self.to_disk(zstd, fd, file)? {
                log(&format!(
                    "fs NUP: a {:.0} MiB compressed file of {} decompressed into a temporary file ({:.1} s), mapped read-only",
                    file.size as f64 / 1048576.0,
                    self.what(),
                    start.elapsed().as_secs_f64()
                ));
                return Ok(Bytes::Mapped(map));
            }
        }
        let room = |size: u64| {
            let mut v = Vec::<u8>::new();
            usize::try_from(size)
                .ok()
                .and_then(|n| v.try_reserve_exact(n).ok())
                .ok_or_else(|| {
                    Error(
                        ENOMEM,
                        format!("out of memory for {} bytes", file.size).into(),
                    )
                })?;
            Ok(v)
        };
        let (mut out, mut stored) = (room(file.size)?, room(file.len)?);
        read(fd, stored.as_mut_ptr(), file.len as usize, file.off)?;
        // SAFETY: the extent was just read, and out has room for the file's size.
        let n = unsafe {
            (zstd.decompress)(
                out.as_mut_ptr().cast(),
                file.size as usize,
                stored.as_ptr().cast(),
                file.len as usize,
            )
        };
        let error = zstd.error(n);
        if error.is_some() || n as u64 != file.size {
            return Err(Error(
                EIO,
                format!(
                    "zstd: {} ({} of {} bytes)",
                    error.unwrap_or("short frame"),
                    if error.is_some() { 0 } else { n },
                    file.size
                )
                .into(),
            ));
        }
        // SAFETY: zstd wrote that many.
        unsafe { out.set_len(n) };
        Ok(Bytes::Heap(out))
    }

    /// Decompresses `file` into an unlinked temporary file, 8 MiB at a time, and maps that. None, with a line in the log, where that cannot be done but
    /// memory may do; an error for a file that is bad either way.
    fn to_disk(&self, zstd: &Zstd, fd: c_int, file: Stored) -> Res<Option<Map>> {
        const CHUNK: usize = 8 << 20;
        let to_memory = |why: String| {
            log(&format!("[RED] fs NUP: {why}: decompressed into memory"));
            Ok(None)
        };
        let dir = String::from_utf8_lossy(&self.temp);
        let no_file = |e: io::Error| {
            to_memory(format!(
                "no temporary file for a {} MiB compressed file in {dir} (errno {})",
                mib(file.size),
                e.raw_os_error().unwrap_or(0)
            ))
        };
        let bad = |why: String| Err(Error(EIO, why.into()));
        let temp = match temp_file(&self.temp) {
            Ok(f) => f,
            Err(e) => return no_file(e),
        };
        let stream = Stream::new(zstd);
        let (mut input, mut output) = (Vec::<u8>::new(), Vec::<u8>::new());
        let (Some(stream), Ok(()), Ok(())) = (
            stream,
            input.try_reserve_exact(CHUNK),
            output.try_reserve_exact(CHUNK),
        ) else {
            return no_file(io::Error::from_raw_os_error(ENOMEM));
        };
        let (mut taken, mut made, mut last) = (0, 0, 0);
        while taken < file.len {
            let n = (file.len - taken).min(CHUNK as u64) as usize;
            read(fd, input.as_mut_ptr(), n, file.off + taken)?;
            taken += n as u64;
            let mut from = InBuffer {
                src: input.as_ptr().cast(),
                size: n,
                pos: 0,
            };
            // Until this chunk is consumed, and at the extent's end until the decoder has given out all it holds (a full output buffer may leave decoded
            // bytes inside it)
            loop {
                let mut to = OutBuffer {
                    dst: output.as_mut_ptr().cast(),
                    size: CHUNK,
                    pos: 0,
                };
                // SAFETY: both buffers have the sizes they say, and input's bytes were just read.
                last = unsafe { (zstd.stream)(stream.0, &mut to, &mut from) };
                if let Some(e) = zstd.error(last) {
                    // e.g. a frame window beyond the streaming limit: the one-shot decoder has none
                    return to_memory(format!(
                        "streaming zstd refused a {} MiB file ({e})",
                        mib(file.size)
                    ));
                }
                if made + to.pos as u64 > file.size {
                    return bad(format!(
                        "zstd: the frame is longer than the file's {} bytes",
                        file.size
                    ));
                }
                // SAFETY: zstd wrote that many.
                let bytes = unsafe { std::slice::from_raw_parts(output.as_ptr(), to.pos) };
                if let Err(e) = temp.write_all_at(bytes, made) {
                    return no_file(e);
                }
                made += to.pos as u64;
                let held = taken == file.len && last != 0 && to.pos == to.size;
                if from.pos == from.size && !held {
                    break;
                }
            }
        }
        if made != file.size {
            return bad(format!(
                "zstd: short frame ({made} of {} bytes; {taken} of {} stored bytes read, the decoder {})",
                file.size,
                file.len,
                if last != 0 {
                    "still wanted input: the extent is cut short"
                } else {
                    "ended its frame there"
                }
            ));
        }
        map(&temp, file.size as usize).map_or_else(no_file, |m| Ok(Some(m)))
    }
}

struct Stream<'a>(*mut c_void, &'a Zstd);
impl<'a> Stream<'a> {
    fn new(zstd: &'a Zstd) -> Option<Self> {
        // SAFETY: no requirement; null when there is no memory.
        let s = unsafe { (zstd.new_stream)() };
        (!s.is_null()).then_some(Self(s, zstd))
    }
}
impl Drop for Stream<'_> {
    fn drop(&mut self) {
        // SAFETY: this stream, which nobody uses any more.
        unsafe { (self.1.free_stream)(self.0) };
    }
}

fn read(fd: c_int, to: *mut u8, n: usize, off: u64) -> Res<()> {
    // SAFETY: the callers' buffers have room for n bytes. An offset past i64 becomes negative, which pread refuses.
    if unsafe { romfs_image_read(fd, to.cast(), n, off as i64) } != 0 {
        return Ok(());
    }
    let e = last_errno();
    Err(Error(
        e,
        format!("cannot read the extent (errno {e})").into(),
    ))
}

/// A new file in `dir` that has no name any more.
fn temp_file(dir: &[u8]) -> io::Result<File> {
    unsafe extern "C" {
        fn mkstemp(template: *mut c_char) -> c_int;
    }
    let mut path = [dir, b"/nup-XXXXXX\0"].concat();
    // SAFETY: a C string it may write to.
    let fd = unsafe { mkstemp(path.as_mut_ptr().cast()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    std::fs::remove_file(OsStr::from_bytes(&path[..path.len() - 1]))?;
    Ok(file)
}

unsafe extern "C" {
    fn mmap(
        at: *mut c_void,
        n: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        off: i64,
    ) -> *mut c_void;
    fn munmap(at: *mut c_void, n: usize) -> c_int;
}
/// The file's pages, read-only. They keep the file after it is closed.
fn map(file: &File, size: usize) -> io::Result<Map> {
    const PROT_READ: c_int = 1;
    const MAP_SHARED: c_int = 1;
    // SAFETY: a new mapping where the system likes.
    let p = unsafe { mmap(null_mut(), size, PROT_READ, MAP_SHARED, file.as_raw_fd(), 0) };
    if p.addr() == usize::MAX {
        return Err(io::Error::last_os_error());
    }
    Ok(Map(p, size))
}

// ---------- A package's metadata ----------

/// The record `kind` of a package's metadata (2: control.nacp): a base or update package of a .nup file. Both numberings are read, SPEC §5's and the one
/// that starts at 0.
pub(crate) fn meta_record(spec: &[u8], kind: u32) -> Option<Vec<u8>> {
    let (path, selector) = split_fit(spec, FILE_MAX, SELECTOR_MAX)?;
    let file = open_file(path).ok()?;
    let mut head = [0; 0x80];
    file.read_exact_at(&mut head, 0).ok()?;
    let nx = Nx::open(&file, &mut head).ok()?;
    let [at, size, end] = [8, 0x10, 0x40].map(|at| u64_at(&head, at));
    let packages = u32_at(&head, 0x48) as usize;
    if !head.starts_with(b"NUP\x01")
        || packages == 0
        || size < 0x30 + PACKAGE as u64 * packages as u64
        || size > 1 << 31
    {
        return None;
    }
    if at.checked_add(size)?
        > nx.as_ref()
            .map_or(file.metadata().ok()?.len(), |view| view.size)
    {
        return None;
    }
    let mut toc = zeroed(size as usize)?;
    read_package(&file, nx.as_ref(), &mut toc, at).ok()?;
    // Add-ons and programs carry no control data of their own here
    let want = match selector {
        b"" => Want::Newest,
        b"base" => Want::Base,
        s => Want::Update(number(s.strip_prefix(b"update/")?)?),
    };
    let mut pick: Option<&[u8]> = None;
    let mut best = 0;
    for p in toc[0x30..].chunks_exact(PACKAGE).take(packages) {
        let (kind, version) = (p[0x18], u32_at(p, 0x14));
        match want {
            Want::Newest if kind == 1 && (pick.is_none() || version > best) => {
                pick = Some(p);
                best = version;
            }
            Want::Newest if kind == 0 && pick.is_none() => pick = Some(p),
            Want::Base if kind == 0 && pick.is_none() => pick = Some(p),
            Want::Update(v) if kind == 1 && version == v && pick.is_none() => pick = Some(p),
            _ => {}
        }
    }
    let p = pick?;
    let (off, len) = (u64_at(p, 0x20), u32_at(p, 0x28));
    if len == 0
        || len > 8 << 20
        || off < at.checked_add(size)?
        || off.checked_add(len.into())? > end
    {
        return None;
    }
    let mut block = vec![0; len as usize];
    read_package(&file, nx.as_ref(), &mut block, off).ok()?;
    // A record of type 0 comes first (u16 type 0, u16 0) from the packer that numbers types one lower
    let shifted = u32::from(block.len() >= 8 && u32_at(&block, 0) == 0);
    let mut rest = &block[..];
    while rest.len() >= 8 {
        let (this, n) = (
            u16::from_le_bytes([rest[0], rest[1]]),
            u32_at(rest, 4) as usize,
        );
        let data = rest[8..].get(..n)?;
        if u32::from(this) + shifted == kind {
            return Some(data.to_vec());
        }
        rest = &rest[8 + n..];
    }
    None
}

// ---------- What the companion and the tests call (nup_image.h) ----------

unsafe extern "C" fn release(aux: *mut c_void) {
    if !aux.is_null() {
        // SAFETY: the box open() made; the image that had it is going.
        drop(unsafe { Box::from_raw(aux.cast::<Aux>()) });
    }
}

/// `text` as a C string of at most `size` bytes, cut off to fit.
///
/// # Safety
/// `to` is writable for `size` bytes.
unsafe fn copy_out(text: &[u8], to: *mut c_char, size: usize) {
    if size == 0 {
        return;
    }
    let n = text.len().min(size - 1);
    // SAFETY: the contract; n + 1 bytes are written.
    unsafe {
        to.cast::<u8>().copy_from_nonoverlapping(text.as_ptr(), n);
        to.add(n).write(0);
    }
}

/// # Safety
/// `spec` is a C string; `file` and `selector` are writable for `file_size` and `selector_size` bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_split(
    spec: *const c_char,
    file: *mut c_char,
    file_size: usize,
    selector: *mut c_char,
    selector_size: usize,
) -> c_int {
    // SAFETY: the contract.
    let spec = unsafe { CStr::from_ptr(spec) }.to_bytes();
    let Some((f, s)) = split_fit(spec, file_size, selector_size) else {
        return 0;
    };
    // SAFETY: the contract.
    unsafe {
        copy_out(f, file, file_size);
        copy_out(s, selector, selector_size);
    }
    1
}

pub(crate) fn is_spec(spec: &[u8]) -> bool {
    split_fit(spec, FILE_MAX, SELECTOR_MAX).is_some()
}

/// # Safety
/// `spec` is null or a C string.
#[unsafe(no_mangle)]
unsafe extern "C" fn nup_is_spec(spec: *const c_char) -> c_int {
    if spec.is_null() {
        return 0;
    }
    // SAFETY: the contract.
    let spec = unsafe { CStr::from_ptr(spec) }.to_bytes();
    is_spec(spec).into()
}

/// The descriptor `fd:<n>/<name>` names: 1, 0 for a path, or -1 with `EBADF` for one that is not open.
///
/// # Safety
/// `file` is a C string, `fd` writable.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_fd_spec(file: *const c_char, fd: *mut c_int) -> c_int {
    // SAFETY: the contract.
    let file = unsafe { CStr::from_ptr(file) }.to_bytes();
    let Some(n) = descriptor(file) else {
        return 0;
    };
    if let Err(e) = open_file(file) {
        set_errno(e.raw_os_error().unwrap_or(EINVAL));
        return -1;
    }
    // SAFETY: the contract.
    unsafe { fd.write(n) };
    1
}

/// Opens the package `spec` names. Null with errno (`EINVAL` for a file that is not a valid NUP or a selector that names no package) and the reason in `why`.
///
/// # Safety
/// `spec` is a C string, `platform` as `nup_image.h` fills it, `why` writable for `size` bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_image_open_host(
    spec: *const c_char,
    platform: &Platform,
    why: *mut c_char,
    size: usize,
) -> *mut Image {
    // SAFETY: the contract.
    open(unsafe { CStr::from_ptr(spec) }.to_bytes(), platform).unwrap_or_else(|Error(e, text)| {
        // SAFETY: the contract.
        unsafe { copy_out(&text, why, size) };
        set_errno(e);
        null_mut()
    })
}

/// Pins compressed file `i` of an image: its bytes until [`nup_z_put`], or null with errno and the reason in `why`.
///
/// # Safety
/// `m` is an open image of [`nup_image_open_host`]'s, `i` the `a` of one of its compressed entries, `why` writable for `size` bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_z_get(
    m: *mut Image,
    i: u64,
    why: *mut c_char,
    size: usize,
) -> *const u8 {
    // SAFETY: the contract.
    let (fd, aux) = unsafe { ((*m).fd, &*(*m).aux.cast::<Aux>()) };
    aux.pin(fd, i as usize).unwrap_or_else(|Error(e, text)| {
        // SAFETY: the contract.
        unsafe { copy_out(&text, why, size) };
        set_errno(e);
        null()
    })
}

/// Gives a [`nup_z_get`] back.
///
/// # Safety
/// As for [`nup_z_get`].
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn nup_z_put(m: *mut Image, i: u64) {
    // SAFETY: the contract.
    unsafe { &*(*m).aux.cast::<Aux>() }.unpin(i as usize);
}

/// At most `size` bytes of a package's metadata record: its full size, or -1 without one.
///
/// # Safety
/// `spec` is a C string, `out` writable for `size` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn nup_meta_record(
    spec: *const c_char,
    kind: u32,
    out: *mut c_void,
    size: usize,
) -> i64 {
    // SAFETY: the contract.
    let Some(r) = meta_record(unsafe { CStr::from_ptr(spec) }.to_bytes(), kind) else {
        return -1;
    };
    // SAFETY: the contract.
    unsafe {
        out.cast::<u8>()
            .copy_from_nonoverlapping(r.as_ptr(), r.len().min(size));
    }
    r.len() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_is_a_file_and_a_selector() {
        type Parts = Option<(&'static [u8], &'static [u8])>;
        let cases: &[(&[u8], Parts)] = &[
            (b"/a/G.nx", Some((b"/a/G.nx", b""))),
            (
                b"fd:7/G.nx:update/7/romfs",
                Some((b"fd:7/G.nx", b"update/7")),
            ),
            (b"/a/G.nup", Some((b"/a/G.nup", b""))),
            (b"G.nsp:base", Some((b"G.nsp", b"base"))),
            (b"G.nup:update/7/romfs", Some((b"G.nup", b"update/7"))),
            (b"G.nup:base/romfs//", Some((b"G.nup", b"base"))),
            (b"G.nup:/romfs", Some((b"G.nup", b""))),
            (b"G.nup:romfs", Some((b"G.nup", b"romfs"))),
            (b"a.nup:x/G.nup:base", Some((b"a.nup:x/G.nup", b"base"))),
            (b"fd:7/G.nup:base", Some((b"fd:7/G.nup", b"base"))),
            (b"/a/folder", None),
            (b"nup", None),
        ];
        for &(spec, parts) in cases {
            assert_eq!(split(spec), parts, "{}", String::from_utf8_lossy(spec));
        }
        assert!(split_fit(b"G.nup:base", 6, 5).is_some());
        assert!(split_fit(b"G.nup:base", 5, 5).is_none());
        assert!(split_fit(b"G.nup:base", 6, 4).is_none());
    }

    #[test]
    fn selectors_name_packages() {
        let of = |s| want(s).map(|(w, program, _)| (w, program)).ok();
        assert_eq!(of(b""), Some((Want::Newest, 0)));
        assert_eq!(of(b"program/3/base"), Some((Want::Base, 3)));
        assert_eq!(of(b"program/15/update/9"), Some((Want::Update(9), 15)));
        assert_eq!(of(b"aoc/12"), Some((Want::Aoc(12), 0)));
        assert_eq!(
            of(b"addon/0123456789ABcdef"),
            Some((Want::AddOn(0x0123_4567_89ab_cdef), 0))
        );
        let bad: [&[u8]; 10] = [
            b"program/0/base",
            b"program/16/base",
            b"program/1",
            b"program/1/aoc/1",
            b"program//base",
            b"update/",
            b"update/1x",
            b"aoc/",
            b"addon/12",
            b"patch",
        ];
        for s in bad {
            assert_eq!(of(s), None, "{}", String::from_utf8_lossy(s));
        }
    }
}
