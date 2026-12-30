// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Direct RomFS mounts over NSP/XCI files. Port of igawa6's peanuts_nsp.c.
//! nx.rs reads containers and sections. The host and companion share the same immutable index and section tables for each live mount.
mod nx;
use crate::romfs_image::{Image, Item, SHARED, descriptor, errno_ptr};
use nx::container::Container;
use nx::keys::Keys;
use nx::nca::{CRYPT_BKTR, FS_PFS0, FS_ROMFS, Nca};
use nx::read_at::{FileAt, clear_os_error, last_os_error, os_text};
use nx::titles::{Title, TitleKind, titles};
use nx::{selection_raw, table_raw};
use std::cell::RefCell;
use std::ffi::{CStr, CString, OsStr, c_char, c_void};
use std::fs;
use std::os::fd::BorrowedFd;
use std::os::unix::ffi::OsStrExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, null_mut};
use std::sync::{Arc, Mutex, Weak};

// Linux and Android errno values used by host_os/fs.rs.
const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const ENOMEM: i32 = 12;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
const EFAULT: i32 = 14;
const ENOKEY: i32 = 126;
const MAX_FILES: usize = 4;
const MAX_SHARED: usize = 16;
#[derive(Debug)]
struct Error(i32, String);
type Result<T> = std::result::Result<T, Error>;
fn invalid(msg: impl Into<String>) -> Error {
    Error(EINVAL, msg.into())
}
fn oom(_: std::collections::TryReserveError) -> Error {
    Error(ENOMEM, "out of memory for the index".into())
}
fn leaf(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or_default()
}
fn text(s: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(s)
}

struct File {
    path: Vec<u8>,
    c: Container,
    titles: Vec<Title>,
}
impl File {
    fn open(path: &[u8], keys: &Keys) -> Result<Self> {
        let name = text(path).into_owned();
        let file = match descriptor(path) {
            // SAFETY: borrowed for the one call, which says so when it is not open
            Some(fd) => unsafe { BorrowedFd::borrow_raw(fd) }
                .try_clone_to_owned()
                .map(fs::File::from)
                .map_err(|_| Error(EBADF, format!("{name}: descriptor {fd} is not open")))?,
            None => fs::File::open(OsStr::from_bytes(path)).map_err(|e| {
                let code = match e.raw_os_error() {
                    Some(ENOENT) => ENOENT,
                    _ => EINVAL,
                };
                Error(code, format!("cannot open {name}: {}", os_text(&e)))
            })?,
        };
        let file = FileAt::of(file).map_err(|_| invalid(format!("{name} is not a file")))?;
        let c = Container::from_reader(name, Arc::new(file), keys).map_err(|e| invalid(e.0))?;
        for e in &c.entries {
            let entry = e.name.as_bytes();
            if entry.len() > 4 && entry[entry.len() - 4..].eq_ignore_ascii_case(b".ncz") {
                return Err(invalid(format!(
                    "{} is a compressed dump (NSZ / XCZ: it holds {}), which is not read where it is: import it to a .nup, or use the NSP / XCI",
                    text(leaf(path)),
                    e.name
                )));
            }
        }
        let titles = titles(&c, keys).map_err(|e| invalid(format!("{}: {e}", text(leaf(path)))))?;
        Ok(Self {
            path: path.to_vec(),
            c,
            titles,
        })
    }
}

/// A title and the file it is in
#[derive(Clone, Copy)]
struct Found<'a> {
    f: &'a File,
    t: &'a Title,
}
impl Found<'_> {
    fn file(&self) -> &[u8] {
        leaf(&self.f.path)
    }
    fn open(&self, role: &str, keys: &Keys) -> Result<Nca> {
        let id = if self.t.kind == TitleKind::AddOn {
            &self.t.data
        } else {
            &self.t.program
        };
        let file = text(self.file());
        let name = format!("{id}.nca");
        let Some(entry) = self.f.c.find(&name).filter(|_| !id.is_empty()) else {
            let missing = if id.is_empty() {
                "(none in its title metadata)"
            } else {
                &name
            };
            return Err(invalid(format!(
                "{file}: the {role} NCA {missing} is not in the file"
            )));
        };
        let mut n =
            Nca::open(&self.f.c, entry, keys).map_err(|e| invalid(format!("{file}: {e}")))?;
        if !n.key_ok() {
            if n.has_rights && self.f.c.personal != 0 {
                return Err(invalid(format!(
                    "{file}: the {role} NCA's ticket is personalized (its title key is wrapped for one console), which is not read"
                )));
            }
            return Err(invalid(format!(
                "{file}: the {role} NCA cannot be decrypted: {}",
                n.key_why
            )));
        }
        if let Some(exefs) = n.find_section(FS_PFS0) {
            let _ = n.prepare(exefs); // build() reads it, and says what is wrong
        }
        Ok(n)
    }
}

fn check(n: &Nca, sec: usize, patch: bool, role: &str) -> Result<()> {
    let code = n.sec(sec).map_or(0, |s| s.crypt_type);
    let reason = match code {
        1 | 3 => return Ok(()),
        4 if patch => return Ok(()),
        2 => "AES-XTS",
        4 => "a patch of another title's RomFS",
        5 | 6 => "AES-CTR without layer hashes",
        _ => "unknown",
    };
    Err(invalid(format!(
        "the {role}'s RomFS section uses encryption type {code} ({reason}), which is not read"
    )))
}

/// The build ID of the program's main, None without an ExeFS
fn build(n: &Nca) -> Result<Option<String>> {
    let Some(sec) = n.find_section(FS_PFS0) else {
        return Ok(None);
    };
    let files = n.pfs0_files(sec).map_err(|e| {
        invalid(format!(
            "the program's ExeFS cannot be read (wrong keys?): {e}"
        ))
    })?;
    let mut h = [0u8; 0x60];
    let main = files.iter().find(|f| f.0 == "main" && f.2 >= 0x60);
    let (_, off, _) = main.ok_or_else(|| invalid("the program's ExeFS has no main"))?;
    n.read(sec, *off, &mut h)
        .map_err(|e| invalid(format!("the program's main cannot be read: {e}")))?;
    if &h[..4] != b"NSO0" {
        return Err(invalid("the program's main is not an NSO (wrong keys?)"));
    }
    Ok(Some(
        h[0x40..0x50].iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

struct Source {
    /// A patch holds its base
    top: Nca,
    section: usize,
    description: Vec<u8>,
}
impl Source {
    fn addon(f: Found, keys: &Keys) -> Result<Self> {
        let t = f.t;
        let top = f.open("add-on data", keys)?;
        let section = top
            .find_section(FS_ROMFS)
            .ok_or_else(|| invalid(format!("add-on {:016x} has no RomFS", t.title_id)))?;
        check(&top, section, false, "add-on")?;
        let mut description = format!("add-on {:016x} v{} of ", t.title_id, t.version).into_bytes();
        description.extend_from_slice(&f.file()[..f.file().len().min(160)]);
        Ok(Self {
            top,
            section,
            description,
        })
    }
    fn game(base: Option<Found>, update: Option<Found>, want: &[u8], keys: &Keys) -> Result<Self> {
        let mut description = Vec::new();
        if let Some(f) = base {
            description.extend_from_slice(b"base ");
            description.extend_from_slice(&f.file()[..f.file().len().min(120)]);
        }
        if let Some(f) = update {
            if base.is_some() {
                description.extend_from_slice(b" + ")
            }
            description.extend(format!("update v{} ", f.t.version).bytes());
            description.extend_from_slice(&f.file()[..f.file().len().min(120)]);
        }
        let base = base.map(|f| f.open("base program", keys)).transpose()?;
        let base = base.map(Arc::new);
        let version = update.map_or(0, |f| f.t.version);
        let mut upd = update.map(|f| f.open("update program", keys)).transpose()?;
        let bsec = base.as_ref().and_then(|b| b.find_section(FS_ROMFS));
        let usec = upd.as_ref().and_then(|u| u.find_section(FS_ROMFS));
        if let (Some(u), Some(sec)) = (upd.as_mut(), usec) {
            if u.sec(sec).is_ok_and(|s| s.crypt_type == CRYPT_BKTR) {
                let Some(b) = &base else {
                    return Err(invalid(format!(
                        "the update v{version} patches the base game's RomFS: the base dump must be among the files"
                    )));
                };
                // A patch can supply the entire RomFS when the base has no such section.
                if let Some(bsec) = bsec {
                    check(b, bsec, false, "base")?
                }
                u.set_update_base(sec, bsec.map(|s| (b.clone(), s)), version)
                    .map_err(|e| invalid(format!("the update's patch tables: {e}")))?;
            }
            check(u, sec, true, "update")?;
        } else if let (Some(b), Some(sec)) = (&base, bsec) {
            if b.sec(sec).is_ok_and(|s| s.sparse.is_some()) {
                return Err(invalid(
                    "the base dump's RomFS is sparse (it holds only what its update reads from it): the update dump must be among the files",
                ));
            }
            check(b, sec, true, "base")?;
        } else {
            return Err(invalid("the game has no RomFS"));
        }
        if !want.is_empty() {
            let mut got = None;
            for n in [upd.as_ref(), base.as_deref()].into_iter().flatten() {
                got = build(n)?;
                if got.is_some() {
                    break;
                }
            }
            let got = got.ok_or_else(|| {
                invalid("the dumps hold no ExeFS to check the game's version against")
            })?;
            if !got
                .as_bytes()
                .get(..want.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(want))
            {
                let note = if upd.is_some() {
                    ""
                } else {
                    " (no update among the files)"
                };
                return Err(invalid(format!(
                    "the dumps are of another version than the running game: their main is build {got}{note}, the game's is {} (use the base and update the game was built from)",
                    text(want)
                )));
            }
        }
        let top = match (upd, usec) {
            (Some(u), Some(sec)) => Some((u, sec)),
            _ => base.and_then(Arc::into_inner).zip(bsec),
        };
        let (top, section) = top.ok_or_else(|| invalid("the game has no RomFS"))?;
        Ok(Self {
            top,
            section,
            description,
        })
    }
}

struct Index {
    entries: Vec<Item>,
    names: Vec<u8>,
}
impl table_raw::Entry for Item {
    fn set_name(&mut self, at: u32, len: u16, dir: bool) {
        self.name = at;
        self.len = len;
        self.kind = (!dir) as u8;
    }
    fn set_file(&mut self, size: u64, off: u64, _: &mut [u64], _: usize) -> Option<()> {
        self.a = off;
        self.b = size;
        self.flags = 8;
        Some(())
    }
    fn set_children(&mut self, first: u64, count: u64) {
        self.a = first;
        self.b = count;
    }
}

fn zeroes<T: Default + Clone>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(oom)?;
    v.resize(n, T::default());
    Ok(v)
}
impl Index {
    fn build(t: &table_raw::Tables<'_>) -> Result<Self> {
        let error = |e: &CStr| invalid(e.to_string_lossy().into_owned());
        let plan = t.plan().map_err(error)?;
        let mut entries = zeroes(plan.entries)?;
        let mut names = zeroes(plan.names)?;
        let mut work = zeroes(plan.entries + plan.width)?;
        t.fill(&mut entries, &mut [], &mut names, &mut work)
            .map_err(error)?;
        Ok(Self { entries, names })
    }
    fn read(source: &Source) -> Result<Self> {
        let sec = source.section;
        let error = |e: nx::NxError| invalid(e.0);
        let start = source.top.sec(sec).map_err(error)?.data_off;
        let end = source.top.read_end(sec).map_err(error)?;
        let read = |off, buf: &mut [u8]| source.top.read(sec, off, buf).map_err(error);
        let mut header = [0; 80];
        read(start, &mut header)?;
        let layout = table_raw::Layout::parse(&header, start, end)
            .map_err(|e| invalid(e.to_string_lossy().into_owned()))?;
        let mut dm = zeroes(layout.dms as usize)?;
        let mut fm = zeroes(layout.fms as usize)?;
        read(layout.dm, &mut dm)?;
        read(layout.fm, &mut fm)?;
        Self::build(&table_raw::Tables {
            dm: &dm,
            fm: &fm,
            layout: &layout,
        })
    }
}

// image is first so the C pointer returned by open is also the Arc data
// pointer. Each successful open transfers one strong reference to the caller.
#[repr(C)]
struct Mount {
    image: Image,
    source: Source,
    index: Index,
    spec: Vec<u8>,
    keys: Vec<u8>,
    title: u64,
    build: Vec<u8>,
}
// SAFETY: only `image` has pointers, into `index`, which nobody changes; any number of
// threads may read a prepared section (nca.rs).
unsafe impl Send for Mount {}
unsafe impl Sync for Mount {}
impl Mount {
    fn open(spec: &[u8], keys: (&[u8], &Keys), title: u64, build: &[u8]) -> Result<Self> {
        let mut files = Vec::with_capacity(MAX_FILES);
        use selection_raw::{Error as SelectError, Kind, Record};
        let mut segments = spec[4..].rsplitn(2, |&b| b == b'|');
        let suffix = segments.next().unwrap_or_default();
        let (paths, pick) = match (segments.next(), suffix.strip_prefix(b"pick/")) {
            (Some(paths), Some(token)) => (paths, Some(token)),
            _ => (&spec[4..], None),
        };
        let mut parts = paths.split(|&b| b == b'|').peekable();
        let mut addon = None;
        while let Some(path) = parts.next() {
            if let Some(id) = path.strip_prefix(b"aoc/").filter(|id| {
                !id.is_empty() && id.iter().all(u8::is_ascii_digit) && parts.peek().is_none()
            }) {
                if id.len() > 4 {
                    return Err(invalid(format!(
                        "no add-on content {} in the dump",
                        text(id)
                    )));
                }
                addon = Some(id.iter().fold(0u32, |n, b| n * 10 + u32::from(b - b'0')));
                break;
            }
            if path.is_empty() {
                return Err(invalid("an empty file name in the dump spec"));
            }
            if files.len() == MAX_FILES {
                return Err(invalid(format!(
                    "more than {MAX_FILES} files in the dump spec"
                )));
            }
            files.push(File::open(path, keys.1)?);
        }
        if files.is_empty() {
            return Err(invalid("no file in the dump spec"));
        }
        let all = files
            .iter()
            .flat_map(|f| f.titles.iter().map(move |t| Found { f, t }));
        let rows = all.map(|item| {
            let t = item.t;
            let (kind, content) = match t.kind {
                TitleKind::Base => (Kind::Base, &t.program),
                TitleKind::Update => (Kind::Update, &t.program),
                TitleKind::AddOn => (Kind::Addon, &t.data),
            };
            Record {
                item,
                kind,
                title: t.title_id,
                app: if kind == Kind::Base {
                    t.title_id
                } else {
                    t.app_id
                },
                version: t.version,
                content: content.as_bytes(),
            }
        });
        let choice =
            selection_raw::choose(rows, title, true, addon, pick).map_err(|err| match err {
                SelectError::WrongApp(f, app) => {
                    let target = if title != 0 { "running game" } else { "base" };
                    let (kind, id) = if f.t.kind == TitleKind::Base {
                        ("base", f.t.title_id)
                    } else {
                        ("update", f.t.app_id)
                    };
                    invalid(format!(
                        "{} holds the {kind} of title {id:016x}, the {target} is {app:016x}",
                        text(f.file())
                    ))
                }
                SelectError::Missing => match addon {
                    Some(index) => invalid(format!("no add-on content {index} in the dump")),
                    None if files.len() > 1 => invalid("no base or update of a game in the dumps"),
                    None => invalid("no base or update of a game in the dump"),
                },
                _ => invalid("direct selection does not match the game or dump, rebuild the game"),
            })?;
        let mut source = match choice.addon {
            Some(f) => Source::addon(f, keys.1)?,
            None => Source::game(choice.base, choice.update, build, keys.1)?,
        };
        let sec = source.section;
        source
            .top
            .prepare(sec)
            .map_err(|e| invalid(format!("the RomFS section's compression table: {e}")))?;
        if source.top.sec(sec).is_ok_and(|s| s.compressed) {
            source.description.extend_from_slice(b", compressed (LZ4)")
        }
        source.description.push(0);
        let index = Index::read(&source)?;
        let image = Image {
            fd: SHARED,
            count: index.entries.len() as u64,
            damaged: 0,
            entries: index.entries.as_ptr(),
            names: index.names.as_ptr(),
            aux: null_mut(),
            release: Some(release),
        };
        Ok(Self {
            image,
            source,
            index,
            spec: spec.to_vec(),
            keys: keys.0.to_vec(),
            title,
            build: build.to_vec(),
        })
    }
}
unsafe extern "C" fn release(image: *mut c_void) {
    if !image.is_null() {
        drop(unsafe { Arc::from_raw(image.cast::<Mount>()) })
    }
}

struct Cache {
    /// The keys file's path, and what it holds
    keys: Option<(Vec<u8>, Keys)>,
    images: Vec<Weak<Mount>>,
}
static CACHE: Mutex<Cache> = Mutex::new(Cache {
    keys: None,
    images: Vec::new(),
});
fn cache() -> std::sync::MutexGuard<'static, Cache> {
    CACHE.lock().unwrap_or_else(|p| p.into_inner())
}
impl Cache {
    fn open(&mut self, spec: &[u8], keys: &CStr, title: u64, build: &[u8]) -> Result<Arc<Mount>> {
        if !spec.starts_with(b"nsp:") || spec.len() >= 1404 {
            return Err(invalid("not a dump spec (nsp:<file>[|<file>...])"));
        }
        if keys.is_empty() {
            return Err(Error(
                ENOKEY,
                "DM_NX_KEYS is not set: it names the keys file (prod.keys) a dump is read with"
                    .into(),
            ));
        }
        let path = keys.to_bytes();
        if self.keys.as_ref().is_none_or(|k| k.0 != path) {
            self.keys = None;
            let keys = Keys::load(OsStr::from_bytes(path).as_ref())
                .map_err(|e| Error(ENOKEY, format!("the keys file (DM_NX_KEYS): {e}")))?;
            self.keys = Some((path.to_vec(), keys));
        }
        self.images.retain(|w| w.strong_count() != 0);
        for m in self.images.iter().filter_map(Weak::upgrade) {
            if m.title == title
                && m.spec == spec
                && m.keys == path
                && m.build.eq_ignore_ascii_case(build)
            {
                return Ok(m);
            }
        }
        let Some((_, keys)) = &self.keys else {
            return Err(Error(ENOKEY, "no keys".into()));
        };
        let m = Arc::new(Mount::open(spec, (path, keys), title, build)?);
        if self.images.len() < MAX_SHARED {
            self.images.push(Arc::downgrade(&m))
        }
        Ok(m)
    }
}

// SAFETY: peanuts_nsp.h passes terminated strings (optional ones may be
// null), a writable error buffer of cap bytes and live images from open.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nsp_is_spec(spec: *const c_char) -> i32 {
    i32::from(
        !spec.is_null()
            && unsafe { CStr::from_ptr(spec) }
                .to_bytes()
                .starts_with(b"nsp:"),
    )
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nsp_open_with_keys(
    spec: *const c_char,
    title: u64,
    build: *const c_char,
    keys: *const c_char,
    why: *mut c_char,
    cap: usize,
) -> *const Image {
    let string = |p: *const c_char| {
        if p.is_null() {
            c""
        } else {
            unsafe { CStr::from_ptr(p) }
        }
    };
    // The files are the player's: a fault of the reader over a damaged one is an open that failed
    let result = catch_unwind(AssertUnwindSafe(|| {
        cache().open(
            string(spec).to_bytes(),
            string(keys),
            title,
            string(build).to_bytes(),
        )
    }));
    match result.unwrap_or_else(|_| Err(invalid("the reader of dumps failed"))) {
        Ok(m) => Arc::into_raw(m).cast(),
        Err(Error(code, msg)) => {
            if cap != 0 && !why.is_null() {
                let n = msg.len().min(cap - 1);
                unsafe {
                    ptr::copy_nonoverlapping(msg.as_ptr(), why.cast(), n);
                    *why.add(n) = 0;
                }
            }
            unsafe { *errno_ptr() = code }
            ptr::null()
        }
    }
}
#[cfg(any(test, not(target_os = "android")))]
#[unsafe(no_mangle)]
extern "C" fn pn_nsp_shared_count() -> i32 {
    cache()
        .images
        .iter()
        .filter(|w| w.strong_count() != 0)
        .count() as i32
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nsp_describe(image: *const Image) -> *const c_char {
    if image.is_null()
        || unsafe { (*image).fd } != SHARED
        || !unsafe { (*image).release }
            .is_some_and(|f| std::ptr::fn_addr_eq(f, release as unsafe extern "C" fn(*mut c_void)))
    {
        return c"none".as_ptr();
    }
    let m = unsafe { &*image.cast::<Mount>() };
    m.source.description.as_ptr().cast()
}
thread_local! {
    static LAST: RefCell<CString> = RefCell::default();
}
/// The calling thread's last failed read.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn pn_nsp_last_error() -> *const c_char {
    LAST.with_borrow(|s| s.as_ptr())
}
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nsp_read(
    image: *const Image,
    item: *const Item,
    off: u64,
    buf: *mut c_void,
    len: usize,
) -> i32 {
    if len == 0 {
        return 1;
    }
    let source = unsafe { &(*image.cast::<Mount>()).source };
    // The host clamps the range to the file. The guest's memory is read into straight:
    // EFAULT tells host_os/fs/files.rs to prepare a protected page and retry.
    let span = unsafe { table_raw::range((*item).a, (*item).b, off, len) };
    let Some((offset, _)) = span.filter(|&(_, n)| n == len) else {
        unsafe { *errno_ptr() = EINVAL };
        return 0;
    };
    // SAFETY: the caller's buffer of len bytes, which the game has given to this read
    let buf = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), len) };
    clear_os_error();
    let read = catch_unwind(AssertUnwindSafe(|| {
        source.top.read(source.section, offset, buf)
    }));
    let why = match read {
        Ok(Ok(())) => return 1,
        Ok(Err(e)) => e.0,
        Err(_) => "the reader of dumps failed".into(),
    };
    let fault = last_os_error() == EFAULT;
    LAST.with_borrow_mut(|s| *s = CString::new(why).unwrap_or_default());
    unsafe { *errno_ptr() = if fault { EFAULT } else { EIO } };
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_groups_children_and_keeps_file_offsets() {
        let layout = table_raw::Layout {
            dm: 0,
            dms: 52,
            fm: 0,
            fms: 72,
            data: 100,
            end: 200,
        };
        let mut dm = [0; 52];
        dm[8] = 24;
        dm[28..36].fill(255);
        dm[36] = 36;
        dm[44] = 1;
        dm[48] = b'd';
        let mut fm = [0; 72];
        for k in [0, 36] {
            fm[k + 4..k + 8].fill(255);
            fm[k + 8] = 23;
            fm[k + 16] = 45;
            fm[k + 28] = 1;
            fm[k + 32] = b'f';
        }
        let index = Index::build(&table_raw::Tables {
            dm: &dm,
            fm: &fm,
            layout: &layout,
        })
        .unwrap();
        assert_eq!(index.names, b"dff");
        let rows: Vec<_> = index.entries.iter().map(|e| (e.a, e.b, e.flags)).collect();
        assert_eq!(rows, [(1, 2, 0), (3, 1, 0), (123, 45, 8), (123, 45, 8)]);
        dm[48] = b'.';
        assert!(
            Index::build(&table_raw::Tables {
                dm: &dm,
                fm: &fm,
                layout: &layout
            })
            .is_err()
        );
    }
}
