// SPDX-License-Identifier: GPL-3.0-only
// The rules and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! RomFS images: one file (`packer/romfs_image.py`), a NUP package, or the player's dumps, read where they lie. Its index is read at the mount; a
//! file handle is then an entry of the image, and a folder lists its consecutive entries. One file in place of a few hundred thousand copies:
//! a folder copy of Tears of the Kingdom's 304,000 files ran a phone's file service out of open files.
//!
//! The images lie in slots of their own, each with its lock and a count of who reads it, so that no read, size or close waits for the path lock while
//! a save is copied. A handle names the slot, how often the slot was taken, and the entry: it stays valid after an Unmount, and an old one cannot
//! reach a slot's next image.

use super::sys::{c, cut, errno};
use super::{FLAG_BADZSTD, FLAG_CHECKED, FLAG_NSP, FLAG_ZSTD, PATH_MAX, lock, log_reads, show};
use crate::nup_image::{self, Aux, Zstd};
use crate::romfs_image::{self, Item, romfs_image_close, romfs_image_open, romfs_image_read};
use crate::{fs_paths, nsp};
use rt_config::env_store;
use rt_config::log::log;
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicU8, Ordering::*};
use std::sync::{Mutex, OnceLock};

type Raw = romfs_image::Image;

const MAX_IMAGES: usize = 1024;

struct Slot {
    image: Option<NonNull<Raw>>,
    readers: u32,
    /// How often the slot was taken.
    turn: u16,
    /// Unmounted: the last reader closes it.
    closing: bool,
}
// SAFETY: an image may be read by any number of threads; it is closed once, by the last.
unsafe impl Send for Slot {}

static SLOTS: [Mutex<Slot>; MAX_IMAGES] = [const {
    Mutex::new(Slot {
        image: None,
        readers: 0,
        turn: 0,
        closing: false,
    })
}; MAX_IMAGES];

/// Closes the image of a slot nobody reads any more. The lock is let go first: a package's cache can be large.
fn close(slot: usize, mut locked: std::sync::MutexGuard<Slot>) {
    let image = locked.image.take();
    locked.closing = false;
    log_reads::forget_image(slot);
    drop(locked);
    if let Some(image) = image {
        // SAFETY: open, and in no slot any more.
        unsafe { romfs_image_close(image.as_ptr()) };
    }
}

/// The image of a mount. Dropped at the Unmount.
pub struct Image(Option<usize>, NonNull<Raw>);
// SAFETY: as for Slot.
unsafe impl Send for Image {}

impl Image {
    fn new(image: NonNull<Raw>) -> Self {
        for (i, slot) in SLOTS.iter().enumerate() {
            let mut slot = lock(slot);
            if slot.image.is_none() {
                slot.image = Some(image);
                slot.closing = false;
                slot.readers = 0;
                slot.turn = slot.turn.wrapping_add(1);
                return Self(Some(i), image);
            }
        }
        Self(None, image)
    }

    /// `None` when all slots are taken.
    pub fn slot(&self) -> Option<usize> {
        self.0
    }

    pub fn view(&self) -> View<'_> {
        // SAFETY: open as long as the mount has it.
        View(unsafe { self.1.as_ref() })
    }

    /// A reader of it, from the mount under the path lock.
    pub fn reader(&self) -> Option<Reader> {
        let slot = self.0?;
        let mut locked = lock(&SLOTS[slot]);
        locked.readers += 1;
        Some(Reader {
            slot,
            turn: locked.turn,
            image: self.1,
        })
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        let Some(slot) = self.0 else {
            // SAFETY: open, and in no slot.
            return unsafe { romfs_image_close(self.1.as_ptr()) };
        };
        let mut locked = lock(&SLOTS[slot]);
        if locked.readers == 0 {
            close(slot, locked);
        } else {
            locked.closing = true;
        }
    }
}

/// Someone who reads an image: a call, or an open file until its CloseFile.
pub struct Reader {
    slot: usize,
    turn: u16,
    image: NonNull<Raw>,
}

const IMAGE_HANDLE: u64 = 1 << 58;

/// Whether a handle is an image's entry. A descriptor never has the flag.
pub fn is_handle(handle: u64) -> bool {
    handle >> 58 == 1
}

fn slot_of(handle: u64) -> usize {
    (handle >> 32) as usize & (MAX_IMAGES - 1)
}

/// What the log of reads knows an image's file by.
pub fn log_key(handle: u64) -> (usize, u32) {
    (slot_of(handle), handle as u32)
}

impl Reader {
    /// Another reader for an open file's handle, with its entry; `None` for a handle that is closed or never was.
    pub fn of(handle: u64) -> Option<(Self, u64)> {
        let (slot, entry) = (slot_of(handle), u64::from(handle as u32));
        let mut locked = lock(&SLOTS[slot]);
        let image = locked.image?;
        // SAFETY: open while it is in the slot.
        if locked.turn != (handle >> 42) as u16 || entry >= unsafe { image.as_ref() }.count {
            return None;
        }
        locked.readers += 1;
        let turn = locked.turn;
        Some((Self { slot, turn, image }, entry))
    }

    /// The handle of a file that stays open: this reader is the file's from now on.
    pub fn keep(self, entry: u64) -> u64 {
        let turn = u64::from(self.turn) << 42;
        let handle = IMAGE_HANDLE | turn | (self.slot as u64) << 32 | entry & 0xffff_ffff;
        std::mem::forget(self);
        handle
    }

    /// The file is closed: its reader goes, after this one.
    pub fn close_file(self) {
        release(self.slot);
    }

    pub fn view(&self) -> View<'_> {
        // SAFETY: open as long as it has a reader.
        View(unsafe { self.image.as_ref() })
    }
}

fn release(slot: usize) {
    let mut locked = lock(&SLOTS[slot]);
    locked.readers = locked.readers.saturating_sub(1);
    if locked.readers == 0 && locked.closing {
        close(slot, locked);
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        release(self.slot);
    }
}

/// An open image.
#[derive(Clone, Copy)]
pub struct View<'a>(&'a Raw);

/// An entry of an image: for a folder `at` is its first entry and `size` how many it has, for a file the offset (of a compressed one, its number) and
/// the size.
#[derive(Clone, Copy)]
pub struct Entry<'a> {
    pub at: u64,
    pub size: u64,
    pub name: &'a [u8],
    pub is_file: bool,
    item: *const Item,
}

impl Entry<'_> {
    /// The flags change while other threads read them: a file is checked once.
    pub fn flags(&self) -> &AtomicU8 {
        // SAFETY: a byte of the image's own index, which is written only through this.
        unsafe { AtomicU8::from_ptr((&raw const (*self.item).flags).cast_mut()) }
    }

    pub fn has(&self, flag: u8) -> bool {
        self.flags().load(Acquire) & flag != 0
    }
}

/// Bytes of a compressed file, held until this goes.
pub struct Pinned<'a> {
    pub bytes: *const u8,
    aux: &'a Aux,
    file: usize,
}

impl Pinned<'_> {
    /// An open file has them until its CloseFile.
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Pinned<'_> {
    fn drop(&mut self) {
        self.aux.unpin(self.file);
    }
}

impl<'a> View<'a> {
    pub fn descriptor(self) -> c_int {
        self.0.fd
    }

    pub fn count(self) -> u64 {
        self.0.count
    }

    pub fn entry(self, k: u64) -> Entry<'a> {
        assert!(k < self.0.count);
        // SAFETY: the index has `count` entries, checked when it was opened, and lives as long as the image. Not read whole: the flags may change.
        unsafe {
            let item = self.0.entries.add(k as usize);
            let name = self
                .0
                .names
                .add((&raw const (*item).name).read_unaligned() as usize);
            let len = (&raw const (*item).len).read_unaligned();
            Entry {
                at: (&raw const (*item).a).read_unaligned(),
                size: (&raw const (*item).b).read_unaligned(),
                name: std::slice::from_raw_parts(name, len.into()),
                is_file: (*item).kind != 0,
                item,
            }
        }
    }

    /// The entry `rest`, a path in the image, names: a folder's entries are sorted by name.
    pub fn find(self, mut rest: &[u8]) -> Result<u64, c_int> {
        let mut at = 0;
        while let Some(start) = rest.iter().position(|&b| b != b'/') {
            let part = &rest[start..];
            let end = part.iter().position(|&b| b == b'/').unwrap_or(part.len());
            let name = &part[..end];
            rest = &part[end..];
            if name == b"." {
                continue;
            }
            let folder = self.entry(at);
            if folder.is_file {
                return Err(libc::ENOTDIR);
            }
            let (mut low, mut high) = (folder.at, folder.at + folder.size);
            at = loop {
                if low >= high {
                    return Err(libc::ENOENT);
                }
                let middle = low + (high - low) / 2;
                match self.entry(middle).name.cmp(name) {
                    std::cmp::Ordering::Equal => break middle,
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            };
        }
        Ok(at)
    }

    /// A package's own state.
    fn aux(self) -> Option<&'a Aux> {
        // SAFETY: only a package's image has one that is no dump's, and it lives as long as the image.
        (self.0.fd != romfs_image::SHARED).then(|| unsafe { self.0.aux.cast::<Aux>().as_ref() })?
    }

    /// `<file> package <selector>`, for messages.
    pub fn what(self) -> &'a CStr {
        let what = self.aux().map(|a| CStr::from_bytes_until_nul(&a.what));
        what.and_then(Result::ok).unwrap_or_default()
    }

    /// The decompressed bytes of a package's file, or the errno and why not.
    pub fn pin(self, entry: &Entry) -> Result<Pinned<'a>, String> {
        let aux = self.aux().ok_or("not a package")?;
        let file = entry.at as usize;
        match aux.pin(self.0.fd, file) {
            Ok(bytes) => Ok(Pinned { bytes, aux, file }),
            Err(e) => Err(show(cut(&e.1, 200)).into_owned()),
        }
    }

    /// Gives an open file's bytes back.
    pub fn unpin(self, entry: &Entry) {
        if let Some(aux) = self.aux() {
            aux.unpin(entry.at as usize);
        }
    }

    /// `n` bytes of a dump's file into the game's memory; false with errno.
    ///
    /// # Safety
    /// `to` is the caller's for `n` bytes, or memory that makes the system answer `EFAULT`; they are inside the file.
    pub unsafe fn read_dump(self, entry: &Entry, off: u64, to: *mut c_void, n: usize) -> bool {
        if entry.has(nup_image::NX) {
            if n == 0 {
                return true;
            }
            // SAFETY: the mount holds the view and the caller checked the file range.
            return unsafe { nup_image::nup_nx_read(self.0, entry.at + off, to, n) != 0 };
        }
        // SAFETY: the caller's contract; an entry of this image.
        unsafe { nsp::pn_nsp_read((&raw const *self.0).cast(), entry.item.cast(), off, to, n) != 0 }
    }

    pub fn describe(self) -> &'a CStr {
        // SAFETY: an open image; the text lives as long.
        unsafe { CStr::from_ptr(nsp::pn_nsp_describe((&raw const *self.0).cast())) }
    }

    /// Another entry for the damaged file `path`: the profile's or `DM_ROMFS_SUBST`'s `<damaged path>=<other path>`, separated by blanks. The name in the
    /// list, and the entry when the image has it.
    fn other_for(self, path: &[u8]) -> Option<(&'static [u8], Option<u64>)> {
        let rest = path.splitn(2, |&b| b == b':').nth(1).unwrap_or(path);
        let start = rest.iter().position(|&b| b != b'/').unwrap_or(rest.len());
        let rest = &rest[start..];
        let list = env_store::fs()
            .romfs_subst
            .or(super::PROFILE.get().map(|p| p.subst));
        let mut pairs = list?.to_bytes().split(|&b| b == b' ' || b == b'\t');
        let other = pairs.find_map(|pair| {
            let eq = pair.iter().position(|&b| b == b'=')?;
            (pair[..eq] == *rest).then(|| &pair[eq + 1..])
        })?;
        let entry = self.find(cut(other, PATH_MAX - 1)).ok();
        Some((other, entry.filter(|&k| k > 0 && self.entry(k).is_file)))
    }

    /// The entry to serve for `k`, `None` for "not found". A `*.zs` file that begins with no zstd frame cannot be decompressed: another one the profile
    /// names is served in its place, or none, as for a file the dump lacks. Ocarina of Time (Switch 2) has three that begin with 12 KB of zeros;
    /// as they are stored a thread of the game asked for one 22 times a second for the whole session. Checked once, at the first open or entry type.
    pub fn serve(self, k: u64, path: &[u8]) -> Option<u64> {
        let entry = self.entry(k);
        if !entry.is_file || entry.name.len() <= 3 || !entry.name.ends_with(b".zs") {
            return Some(k);
        }
        let flags = entry.flags().load(Acquire);
        if flags & FLAG_CHECKED != 0 {
            return if flags & FLAG_BADZSTD != 0 {
                self.other_for(path)?.1
            } else {
                Some(k)
            };
        }
        let other = self.other_for(path);
        if let Some((name, Some(k))) = other {
            log(format_args!(
                "[RED] fs {} is a known damaged file: served as {} (romfs_substitute)",
                show(path),
                show(name)
            ));
            entry.flags().fetch_or(FLAG_CHECKED | FLAG_BADZSTD, Release);
            return Some(k);
        }
        static CHECK: OnceLock<bool> = OnceLock::new();
        let mut bad = false;
        if *CHECK.get_or_init(env_store::romfs_zstd_check)
            && entry.size >= 4
            && let Some(head) = self.head(&entry)
        {
            let magic = u32::from_le_bytes(head);
            bad = magic != 0xFD2F_B528 && magic & 0xFFFF_FFF0 != 0x184D_2A50;
            if bad {
                let [a, b, c, d] = head;
                log(format_args!(
                    "[RED] fs {} is not a zstd stream (begins {a:02x} {b:02x} {c:02x} {d:02x}; damaged): answered \"not found\"{} (DM_ROMFS_ZSTD_CHECK=0 serves it as stored)",
                    show(path),
                    if other.is_some() {
                        ", its substitute is not in the image"
                    } else {
                        ""
                    }
                ));
            }
        }
        let checked = FLAG_CHECKED | if bad { FLAG_BADZSTD } else { 0 };
        entry.flags().fetch_or(checked, Release);
        (!bad).then_some(k)
    }

    /// A file's first four bytes.
    fn head(self, entry: &Entry) -> Option<[u8; 4]> {
        let mut head = [0; 4];
        let to = head.as_mut_ptr().cast();
        if self.aux().is_some() && entry.has(FLAG_ZSTD) {
            // SAFETY: the file has four bytes and more, and the pin holds them.
            return self
                .pin(entry)
                .ok()
                .map(|p| unsafe { p.bytes.cast::<[u8; 4]>().read() });
        }
        // SAFETY: four bytes of room; the file has as many.
        let read = unsafe {
            if entry.has(FLAG_NSP | nup_image::NX) {
                self.read_dump(entry, 0, to, 4)
            } else {
                romfs_image_read(self.0.fd, to, 4, entry.at as i64) != 0
            }
        };
        read.then_some(head)
    }
}

/// `<file>.nup[:<selector>]` or `nsp:<dump>[|<dump>]`, not a path of the host's.
pub fn is_spec(path: &[u8]) -> bool {
    nup_image::is_spec(path) || is_dump(path)
}

fn is_dump(path: &[u8]) -> bool {
    path.starts_with(b"nsp:")
}

/// Opens an image, a package or dumps, checked whole. `None` with a red line when it cannot be.
pub fn open(path: &[u8]) -> Option<Image> {
    let raw = if is_dump(path) {
        open_dump(path)
    } else if nup_image::is_spec(path) {
        open_package(path)
    } else {
        open_romfs(path)
    };
    raw.map(Image::new)
}

/// The dumps must be the running game's: their application ID and main's build ID are checked.
fn open_dump(path: &[u8]) -> Option<NonNull<Raw>> {
    static PROGRAM: OnceLock<u64> = OnceLock::new();
    let program = *PROGRAM.get_or_init(super::program_of_run);
    let mut why = [0u8; 400];
    let build = crate::host_os::module::main_build();
    // SAFETY: C strings and the room given.
    let m = unsafe {
        open_dump_host(
            c(path).as_ptr(),
            program,
            build.as_ptr(),
            why.as_mut_ptr().cast(),
            why.len(),
        )
    };
    let Some(m) = NonNull::new(m) else {
        let e = errno();
        let why = CStr::from_bytes_until_nul(&why).unwrap_or_default();
        log(format_args!(
            "[RED] fs dumps {}: {} (errno={e})",
            show(path),
            show(why.to_bytes())
        ));
        return None;
    };
    // SAFETY: just opened.
    let view = View(unsafe { m.as_ref() });
    log(format_args!(
        "fs dumps {}: {} entries, read where they are ({})",
        show(path),
        view.count(),
        show(view.describe().to_bytes())
    ));
    Some(m)
}

fn open_package(path: &[u8]) -> Option<NonNull<Raw>> {
    let mut why = [0u8; 256];
    // SAFETY: a C string and the room given.
    let m = unsafe { open_package_host(c(path).as_ptr(), why.as_mut_ptr().cast(), why.len()) };
    let e = errno();
    let why = CStr::from_bytes_until_nul(&why).unwrap_or_default();
    let Some(m) = NonNull::new(m) else {
        // An add-on's <index>.nsp is read as a plaintext NSP first (nsp_toc.rs). One that is not is the add-on's own dump (NSP or XCI).
        let split = path.windows(9).position(|w| w == b".nsp:aoc/");
        if let Some(at) = split.map(|at| at + 4)
            && !path[at - 3..].windows(5).any(|w| w == b".nsp:")
        {
            let dump = [b"nsp:", &path[..at], b"|", &path[at + 1..]].concat();
            if dump.len() < 1100 {
                log(format_args!(
                    "fs NUP {}: upstream's reader of plaintext NSPs did not take it ({}); read as the add-on's own dump instead",
                    show(path),
                    show(why.to_bytes())
                ));
                return open_dump(&dump);
            }
        }
        log(format_args!(
            "[RED] fs NUP {}: {} (errno={e})",
            show(path),
            show(why.to_bytes())
        ));
        return None;
    };
    // SAFETY: just opened, a package.
    let (view, aux) = unsafe { (m.as_ref(), &*m.as_ref().aux.cast::<Aux>()) };
    log(format_args!(
        "fs NUP {}: {} entries, {} compressed files (decompressed when opened, cache {} MiB)",
        show(path),
        view.count,
        aux.count,
        aux.budget >> 20
    ));
    Some(m)
}

fn open_romfs(path: &[u8]) -> Option<NonNull<Raw>> {
    // SAFETY: a C string.
    let m = NonNull::new(unsafe { romfs_image_open(c(path).as_ptr()) });
    let Some(m) = m else {
        log(format_args!(
            "[RED] fs RomFS image {} is not a complete image (copied in part? errno={})",
            show(path),
            errno()
        ));
        return None;
    };
    // SAFETY: just opened.
    let view = unsafe { m.as_ref() };
    log(format_args!(
        "fs RomFS image {}: {} entries",
        show(path),
        view.count
    ));
    if view.damaged != 0 {
        log(format_args!(
            "[RED] fs RomFS image {}: damaged files {}: the image marks them as failing a hash check when it was made; a crash or a wrong picture may come from their bytes",
            show(path),
            view.damaged
        ));
    }
    Some(m)
}

// ---------- The packages' decompressor, and the companion's view of all this ----------

unsafe extern "C" {
    // zstddec (third_party)
    fn ZSTD_decompress(to: *mut c_void, room: usize, from: *const c_void, n: usize) -> usize;
    fn ZSTD_isError(code: usize) -> c_uint;
    fn ZSTD_getErrorName(code: usize) -> *const c_char;
    fn ZSTD_createDStream() -> *mut c_void;
    fn ZSTD_freeDStream(stream: *mut c_void) -> usize;
    fn ZSTD_decompressStream(
        stream: *mut c_void,
        out: *mut nup_image::OutBuffer,
        input: *mut nup_image::InBuffer,
    ) -> usize;
    /// `plat_android.c`.
    fn plat_sha256(data: *const c_void, n: usize, out: *mut u8);
}

pub static ZSTD: Zstd = Zstd {
    decompress: ZSTD_decompress,
    is_error: ZSTD_isError,
    error_name: ZSTD_getErrorName,
    new_stream: ZSTD_createDStream,
    free_stream: ZSTD_freeDStream,
    stream: ZSTD_decompressStream,
};

unsafe extern "C" fn open_package_host(
    spec: *const c_char,
    why: *mut c_char,
    n: usize,
) -> *mut Raw {
    let env = env_store::fs();
    let set = |v: Option<&'static CStr>| v.filter(|v| !v.is_empty());
    // SAFETY: C strings. A fraction of a MiB is for the tests.
    let disk = set(env.nup_disk).map_or(64.0, |v| unsafe { libc::strtod(v.as_ptr(), null_mut()) });
    let platform = nup_image::Platform {
        sha256: plat_sha256,
        zstd: Some(&ZSTD),
        budget: (set(env.nup_cache).map_or(128, |v| env_store::leading(v.to_bytes())) as u64) << 20,
        disk_min: (disk * 1048576.0) as u64,
        temp: env.tmpdir.map_or(std::ptr::null(), CStr::as_ptr),
    };
    // SAFETY: the caller's contract.
    unsafe { nup_image::nup_image_open_host(spec, &platform, why, n) }
}

unsafe extern "C" fn open_dump_host(
    spec: *const c_char,
    title: u64,
    build: *const c_char,
    why: *mut c_char,
    n: usize,
) -> *mut Raw {
    let keys = env_store::fs().keys.map_or(std::ptr::null(), CStr::as_ptr);
    // SAFETY: the caller's contract. Never written but for its flags, which are atomic.
    unsafe {
        nsp::pn_nsp_open_with_keys(spec, title, build, keys, why, n)
            .cast_mut()
            .cast()
    }
}

/// `pn_nup_ops` of `rt-companion/src/nup.rs`: the companion reads the same images with the host's cache.
#[repr(C)]
pub struct ForCompanion {
    split: unsafe extern "C" fn(*const c_char, *mut c_char, usize, *mut c_char, usize) -> c_int,
    open: unsafe extern "C" fn(*const c_char, *mut c_char, usize) -> *mut Raw,
    close: unsafe extern "C" fn(*mut Raw),
    read: unsafe extern "C" fn(c_int, *mut c_void, usize, i64) -> c_int,
    pin: unsafe extern "C" fn(*mut Raw, u64, *mut c_char, usize) -> *const u8,
    unpin: unsafe extern "C" fn(*mut Raw, u64),
    is_dump: unsafe extern "C" fn(*const c_char) -> c_int,
    dump_open:
        unsafe extern "C" fn(*const c_char, u64, *const c_char, *mut c_char, usize) -> *mut Raw,
    describe: unsafe extern "C" fn(*const Raw) -> *const c_char,
    dump_read: unsafe extern "C" fn(*const Raw, *const Item, u64, *mut c_void, usize) -> c_int,
    nx_read: unsafe extern "C" fn(*const Raw, u64, *mut c_void, usize) -> c_int,
}

#[unsafe(no_mangle)]
pub static pn_nup_images: ForCompanion = ForCompanion {
    split: nup_image::nup_split,
    open: open_package_host,
    close: romfs_image_close,
    read: romfs_image_read,
    pin: nup_image::nup_z_get,
    unpin: nup_image::nup_z_put,
    is_dump: nsp::pn_nsp_is_spec,
    dump_open: open_dump_host,
    describe: nsp::pn_nsp_describe,
    dump_read: nsp::pn_nsp_read,
    nx_read: nup_image::nup_nx_read,
};

/// What a path on an image leads to: a reader of the image and the entry, or the errno. `None` for any other mount, and for a path the mods' folders
/// have, which then opens as a file of the host.
pub fn on_image(path: &[u8]) -> Option<Result<(Reader, u64), c_int>> {
    use super::mounts::{TABLE, matches, table};
    let mut locked = lock(&TABLE);
    let table = table(&mut locked);
    let path = fs_paths::forward(path, PATH_MAX);
    let m = table.mounts.iter().find(|m| matches(m, &path))?;
    let image = m.image.as_ref()?;
    let rest = match fs_paths::normalized(&path[m.name.len() + 1..], PATH_MAX) {
        Ok(rest) => rest,
        Err(refused) => return Some(Err(super::names::errno_of(refused))),
    };
    if !m.overlay.is_empty() && table.indexes.overlay(m, &rest).is_ok() {
        return None;
    }
    Some(
        image
            .view()
            .find(&rest)
            .and_then(|k| Ok((image.reader().ok_or(libc::EMFILE)?, k))),
    )
}
