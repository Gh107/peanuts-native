// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
//! Direct RomFS mounts over NSP/XCI files. Port of igawa6's peanuts_nsp.c.
//! The importer reads containers and sections. The host and companion share
//! the same immutable index and section tables for each live mount.
mod ffi;
#[path = "../../../archives/src/nx/table_raw.rs"]
mod table_raw;
use crate::romfs_image::{Image, Item, SHARED, descriptor, errno_ptr};
use ffi::*;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{self, NonNull, null_mut};
use std::sync::{Arc, Mutex, Weak};

#[path = "../../../archives/src/nx/selection_raw.rs"]
mod selection_raw;

// Linux and Android errno values used by host_os/fs.rs.
const ENOENT: i32 = 2;
const EBADF: i32 = 9;
const ENOMEM: i32 = 12;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
const EFAULT: i32 = 14;
const ENOKEY: i32 = 126;
const F_GETFD: i32 = 1;
const ROMFS: i32 = 0;
const PFS0: i32 = 1;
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
fn last() -> String {
    unsafe { CStr::from_ptr(nximport_last_error()) }
        .to_string_lossy()
        .into_owned()
}
fn bytes(buf: &[c_char]) -> &[u8] {
    // Fixed-size fields from the importer always contain a terminating NUL.
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_bytes()
}
fn leaf(path: &[u8]) -> &[u8] {
    path.rsplit(|&c| c == b'/').next().unwrap_or_default()
}
fn text(s: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(s)
}

// The importer keeps pointers into the container and from an update to its base.
// Transfer each allocation to its raw owner before C stores its address.
// Moving the owner must not reborrow the object behind those pointers.
struct File {
    container: NonNull<Container>,
    titles: *mut Title,
    count: i32,
}
impl Drop for File {
    fn drop(&mut self) {
        unsafe {
            free(self.titles.cast());
            nx_container_close(self.container.as_ptr());
            drop(Box::from_raw(self.container.as_ptr()));
        }
    }
}
impl File {
    fn open(path: &[u8]) -> Result<Self> {
        let fd = descriptor(path).unwrap_or(-1);
        if fd >= 0 && unsafe { fcntl(fd, F_GETFD) } < 0 {
            return Err(Error(
                EBADF,
                format!("{}: descriptor {fd} is not open", text(path)),
            ));
        }
        let name = CString::new(path).unwrap();
        let mut c = Box::<Container>::new_uninit();
        if unsafe { nx_container_open_rt(c.as_mut_ptr(), name.as_ptr(), fd) } != 0 {
            let code = if unsafe { *errno_ptr() } == ENOENT {
                ENOENT
            } else {
                EINVAL
            };
            return Err(Error(code, last()));
        }
        let mut file = Self {
            // SAFETY: a successful open initializes the entire NxContainer.
            container: NonNull::new(Box::into_raw(unsafe { c.assume_init() })).unwrap(),
            titles: null_mut(),
            count: 0,
        };
        let c = unsafe { file.container.as_ref() };
        for i in 0..c.count {
            let entry = bytes(unsafe { &(*c.entries.add(i as usize)).name });
            if entry.len() > 4 && entry[entry.len() - 4..].eq_ignore_ascii_case(b".ncz") {
                return Err(invalid(format!(
                    "{} is a compressed dump (NSZ / XCZ: it holds {}), which is not read where it is: import it to a .nup, or use the NSP / XCI",
                    text(leaf(path)),
                    text(entry)
                )));
            }
        }
        if unsafe { nx_dump_titles(file.container.as_ptr(), &mut file.titles, &mut file.count) }
            != 0
        {
            return Err(invalid(format!("{}: {}", text(leaf(path)), last())));
        }
        Ok(file)
    }
    fn titles(&self) -> &[Title] {
        // Successful nx_dump_titles always returns at least one title.
        unsafe { std::slice::from_raw_parts(self.titles, self.count as usize) }
    }
}
impl Title {
    fn file(&self) -> &[u8] {
        leaf(bytes(unsafe { &(*self.container).path }))
    }
    fn open(&self, role: &str) -> Result<OwnedNca> {
        let id = bytes(if self.kind == 2 {
            &self.data
        } else {
            &self.program
        });
        let name = CString::new([id, b".nca"].concat()).unwrap();
        let entry = unsafe { nx_container_find(self.container, name.as_ptr()) };
        let file = text(self.file());
        if id.is_empty() || entry.is_null() {
            let missing = if id.is_empty() {
                "(none in its title metadata)".into()
            } else {
                name.to_string_lossy()
            };
            return Err(invalid(format!(
                "{file}: the {role} NCA {missing} is not in the file"
            )));
        }
        let mut n = Box::<Nca>::new_uninit();
        if unsafe { nx_nca_open(n.as_mut_ptr(), self.container, entry) } != 0 {
            return Err(invalid(format!("{file}: {}", last())));
        }
        // SAFETY: nx_nca_open initializes the NCA and cleans up failed opens.
        let n = OwnedNca(NonNull::new(Box::into_raw(unsafe { n.assume_init() })).unwrap());
        if n.key_ok == 0 {
            if n.rights != 0 && unsafe { (*self.container).personal } != 0 {
                return Err(invalid(format!(
                    "{file}: the {role} NCA's ticket is personalized (its title key is wrapped for one console), which is not read"
                )));
            }
            return Err(invalid(format!(
                "{file}: the {role} NCA cannot be decrypted: {}",
                text(bytes(&n.reason))
            )));
        }
        Ok(n)
    }
}
struct OwnedNca(NonNull<Nca>);
impl std::ops::Deref for OwnedNca {
    type Target = Nca;
    fn deref(&self) -> &Nca {
        // SAFETY: only a successfully opened NCA becomes an OwnedNca.
        unsafe { self.0.as_ref() }
    }
}
impl Drop for OwnedNca {
    fn drop(&mut self) {
        // No tree or patch still refers to this allocation when it is closed.
        unsafe {
            nx_nca_close(self.0.as_ptr());
            drop(Box::from_raw(self.0.as_ptr()));
        }
    }
}
struct Tree(*mut Node);
impl Drop for Tree {
    fn drop(&mut self) {
        unsafe { nx_node_free(self.0) }
    }
}
impl Nca {
    fn romfs(&self) -> i32 {
        unsafe { nx_nca_find_section(self, ROMFS) }
    }
    fn check(&self, sec: i32, patch: bool, role: &str) -> Result<()> {
        let code = self.sections[sec as usize].crypt;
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
}
impl OwnedNca {
    fn build(&mut self) -> Result<Option<String>> {
        let sec = unsafe { nx_nca_find_section(self.0.as_ptr(), PFS0) };
        if sec < 0 {
            return Ok(None);
        }
        let root = Tree(unsafe { nx_pfs0_tree(self.0.as_ptr(), sec) });
        if root.0.is_null() {
            return Err(invalid(format!(
                "the program's ExeFS cannot be read (wrong keys?): {}",
                last()
            )));
        }
        let f = unsafe { nx_node_find(root.0, c"main".as_ptr()) };
        let mut h = [0u8; 0x60];
        if f.is_null() || unsafe { (*f).dir != 0 || (*f).size < h.len() as u64 } {
            return Err(invalid("the program's ExeFS has no main"));
        }
        if unsafe { nx_node_read(f, 0, h.as_mut_ptr().cast(), h.len()) } != 0 {
            return Err(invalid(format!(
                "the program's main cannot be read: {}",
                last()
            )));
        }
        if &h[..4] != b"NSO0" {
            return Err(invalid("the program's main is not an NSO (wrong keys?)"));
        }
        Ok(Some(format!(
            "{:032x}",
            u128::from_be_bytes(h[0x40..0x50].try_into().unwrap())
        )))
    }
}

struct Source {
    top: OwnedNca,
    // A patch points into its base. Drop the active section before the base.
    _base: Option<OwnedNca>,
    section: i32,
    description: Vec<u8>,
}
impl Source {
    fn addon(t: &Title) -> Result<Self> {
        let base = t.open("add-on data")?;
        let section = base.romfs();
        if section < 0 {
            return Err(invalid(format!("add-on {:016x} has no RomFS", t.id)));
        }
        base.check(section, false, "add-on")?;
        let mut description = format!("add-on {:016x} v{} of ", t.id, t.version).into_bytes();
        description.extend_from_slice(&t.file()[..t.file().len().min(160)]);
        Ok(Self {
            top: base,
            _base: None,
            section,
            description,
        })
    }
    fn game(base: Option<&Title>, update: Option<&Title>, build: &[u8]) -> Result<Self> {
        let mut description = Vec::new();
        if let Some(t) = base {
            description.extend_from_slice(b"base ");
            description.extend_from_slice(&t.file()[..t.file().len().min(120)]);
        }
        if let Some(t) = update {
            if base.is_some() {
                description.extend_from_slice(b" + ")
            }
            description.extend(format!("update v{} ", t.version).bytes());
            description.extend_from_slice(&t.file()[..t.file().len().min(120)]);
        }
        let mut base = base.map(|t| t.open("base program")).transpose()?;
        let mut upd = update.map(|t| t.open("update program")).transpose()?;
        let bsec = base.as_deref().map_or(-1, Nca::romfs);
        let usec = upd.as_deref().map_or(-1, Nca::romfs);
        if usec >= 0 {
            let u = upd.as_mut().unwrap();
            if u.sections[usec as usize].crypt == 4 {
                let version = update.unwrap().version;
                let Some(b) = base.as_mut() else {
                    return Err(invalid(format!(
                        "the update v{version} patches the base game's RomFS: the base dump must be among the files"
                    )));
                };
                // A patch can supply the entire RomFS when the base has no such section.
                if bsec >= 0 {
                    b.check(bsec, false, "base")?
                }
                if unsafe {
                    nx_nca_set_update_base(u.0.as_ptr(), usec, b.0.as_ptr(), bsec, version)
                } != 0
                {
                    return Err(invalid(format!("the update's patch tables: {}", last())));
                }
            }
            u.check(usec, true, "update")?;
        } else if bsec >= 0 {
            let b = base.as_deref().unwrap();
            if !b.sections[bsec as usize].sparse.is_null() {
                return Err(invalid(
                    "the base dump's RomFS is sparse (it holds only what its update reads from it): the update dump must be among the files",
                ));
            }
            b.check(bsec, true, "base")?;
        } else {
            return Err(invalid("the game has no RomFS"));
        }
        if !build.is_empty() {
            let mut got = None;
            for n in [upd.as_mut(), base.as_mut()].into_iter().flatten() {
                got = n.build()?;
                if got.is_some() {
                    break;
                }
            }
            let got = got.ok_or_else(|| {
                invalid("the dumps hold no ExeFS to check the game's version against")
            })?;
            if !got
                .as_bytes()
                .get(..build.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(build))
            {
                let note = if upd.is_some() {
                    ""
                } else {
                    " (no update among the files)"
                };
                return Err(invalid(format!(
                    "the dumps are of another version than the running game: their main is build {got}{note}, the game's is {} (use the base and update the game was built from)",
                    text(build)
                )));
            }
        }
        let (top, section) = if usec >= 0 {
            (upd.unwrap(), usec)
        } else {
            (base.take().unwrap(), bsec)
        };
        Ok(Self {
            top,
            _base: base,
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
        let s = &source.top.sections[sec as usize];
        // SAFETY: nx_sec_share prepared the tables. The mount owns them through source.top.
        let end = unsafe {
            if let Some(c) = s.compression.as_ref() {
                s.data_off
                    .checked_add(c.total)
                    .ok_or_else(|| invalid("RomFS section too large"))?
            } else {
                s.patch.as_ref().map_or(s.size, |b| b.total)
            }
        };
        let read = |off, buf: &mut [u8]| {
            // SAFETY: the section lives across this synchronous read into buf.
            if !buf.is_empty()
                && unsafe {
                    nx_sec_read_tc(
                        source.top.0.as_ptr(),
                        sec,
                        off,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        null_mut(),
                    )
                } != 0
            {
                return Err(invalid(last()));
            }
            Ok(())
        };
        let mut header = [0; 80];
        read(s.data_off, &mut header)?;
        let layout = table_raw::Layout::parse(&header, s.data_off, end)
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
    files: Vec<File>,
    index: Index,
    spec: Vec<u8>,
    keys: Vec<u8>,
    title: u64,
    build: Vec<u8>,
}
// SAFETY: after nx_sec_share the importer permits simultaneous reads with
// a null scratch cache. The index and descriptor owners outlive every read.
unsafe impl Send for Mount {}
unsafe impl Sync for Mount {}
impl Mount {
    fn open(spec: &[u8], keys: &[u8], title: u64, build: &[u8]) -> Result<Self> {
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
            files.push(File::open(path)?);
        }
        if files.is_empty() {
            return Err(invalid("no file in the dump spec"));
        }
        let rows = files.iter().flat_map(File::titles).filter_map(|t| {
            let kind = match t.kind {
                0 => Kind::Base,
                1 => Kind::Update,
                2 => Kind::Addon,
                _ => return None,
            };
            Some(Record {
                item: t,
                kind,
                title: t.id,
                app: if kind == Kind::Base { t.id } else { t.app },
                version: t.version,
                content: bytes(if kind == Kind::Addon {
                    &t.data
                } else {
                    &t.program
                }),
            })
        });
        let choice =
            selection_raw::choose(rows, title, true, addon, pick).map_err(|err| match err {
                SelectError::WrongApp(t, app) => {
                    let target = if title != 0 { "running game" } else { "base" };
                    let (kind, id) = if t.kind == 0 {
                        ("base", t.id)
                    } else {
                        ("update", t.app)
                    };
                    invalid(format!(
                        "{} holds the {kind} of title {id:016x}, the {target} is {app:016x}",
                        text(t.file())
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
            Some(t) => Source::addon(t)?,
            None => Source::game(choice.base, choice.update, build)?,
        };
        let sec = source.section;
        let top = source.top.0.as_ptr();
        if unsafe { nx_sec_share(top, sec) } != 0 {
            return Err(invalid(format!(
                "the RomFS section's compression table: {}",
                last()
            )));
        }
        if source.top.sections[sec as usize].compressed != 0 {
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
            files,
            index,
            spec: spec.to_vec(),
            keys: keys.to_vec(),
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
    keys: Vec<u8>,
    images: Vec<Weak<Mount>>,
}
static CACHE: Mutex<Cache> = Mutex::new(Cache {
    keys: Vec::new(),
    images: Vec::new(),
});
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
        // The importer's process-wide key table is loaded only under CACHE.
        if self.keys != keys.to_bytes() || unsafe { KEYS_LOADED } == 0 {
            self.keys.clear();
            if unsafe { nximport_keys(keys.as_ptr()) } != 0 {
                return Err(Error(
                    ENOKEY,
                    format!("the keys file (DM_NX_KEYS): {}", last()),
                ));
            }
            self.keys.extend_from_slice(keys.to_bytes());
        }
        self.images.retain(|w| w.strong_count() != 0);
        for m in self.images.iter().filter_map(Weak::upgrade) {
            if m.title == title
                && m.spec == spec
                && m.keys == self.keys
                && m.build.eq_ignore_ascii_case(build)
            {
                return Ok(m);
            }
        }
        let m = Arc::new(Mount::open(spec, &self.keys, title, build)?);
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
    let result = CACHE.lock().unwrap().open(
        string(spec).to_bytes(),
        string(keys),
        title,
        string(build).to_bytes(),
    );
    match result {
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
    CACHE
        .lock()
        .unwrap()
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
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn pn_nsp_last_error() -> *const c_char {
    unsafe { nximport_last_error() }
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
    // The host clamps the range to the file. Pass its guest pointer straight
    // through: EFAULT tells host_os/fs/files.rs to prepare a protected page and retry.
    let span = unsafe { table_raw::range((*item).a, (*item).b, off, len) };
    let Some((offset, _)) = span.filter(|&(_, n)| n == len) else {
        unsafe { *errno_ptr() = EINVAL };
        return 0;
    };
    unsafe {
        *errno_ptr() = 0;
        if nx_sec_read_tc(
            source.top.0.as_ptr(),
            source.section,
            offset,
            buf,
            len,
            null_mut(),
        ) != 0
        {
            if *errno_ptr() != EFAULT {
                *errno_ptr() = EIO
            }
            return 0;
        }
    }
    1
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
