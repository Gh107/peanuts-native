// SPDX-License-Identifier: GPL-3.0-only
// The answers and what they were checked on are from igawa6's C implementation in engine/host/hle_fs.c.
//! Files: open, read, write, and the changes to the entries of a mount. A handle is the host's descriptor or an image's entry ([`super::image`]).

use super::image::{self, Reader, on_image};
use super::mounts::{Table, is_root, is_save, matches, path_mounted, table};
use super::names::{For, Found, set_guest_name};
use super::sys::{self, Sys, empty_dir, errno, exists, rm_tree};
use super::{
    DIRECTORY_NOT_EMPTY, FAIL, FLAG_DAMAGED, FLAG_NSP, FLAG_REPORTED, FLAG_ZSTD, OK, PATH_EXISTS,
    PATH_NOT_FOUND, READ, WRITE_OR_APPEND, answer, clock_s, die, dm_thread_save_request,
    dm_thread_service_request, incoming, labels, lock, log_reads, now_ns, out, prepare, refused,
    save, show, text, verbose,
};
use crate::fs_paths;
use rt_config::log::{Hex, log};
use std::ffi::{c_char, c_int, c_void};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

pub const DESCRIPTORS: usize = 65536;
/// Descriptor to the mode it was opened with.
static MODES: [AtomicU8; DESCRIPTORS] = [const { AtomicU8::new(0) }; DESCRIPTORS];

// ---------- What the files cost ----------

/// The host's time in open(2) and pread(2) for the game, all threads.
struct Cost {
    opens: AtomicU64,
    open_ns: AtomicU64,
    reads: AtomicU64,
    read_ns: AtomicU64,
    bytes: AtomicU64,
    said: AtomicU64,
}
static COST: Cost = Cost {
    opens: AtomicU64::new(0),
    open_ns: AtomicU64::new(0),
    reads: AtomicU64::new(0),
    read_ns: AtomicU64::new(0),
    bytes: AtomicU64::new(0),
    said: AtomicU64::new(0),
};

impl Cost {
    fn opened(&self, start: u64) {
        let now = now_ns();
        self.opens.fetch_add(1, Relaxed);
        self.open_ns.fetch_add(now.wrapping_sub(start), Relaxed);
        self.say(now);
    }

    fn read(&self, start: u64, bytes: usize) {
        let now = now_ns();
        self.reads.fetch_add(1, Relaxed);
        self.read_ns.fetch_add(now.wrapping_sub(start), Relaxed);
        self.bytes.fetch_add(bytes as u64, Relaxed);
        self.say(now);
    }

    /// With `DM_FS`, a line every 2 s while the game reads.
    fn say(&self, now: u64) {
        let last = self.said.load(Relaxed);
        if !verbose()
            || now.wrapping_sub(last) <= 2_000_000_000
            || self
                .said
                .compare_exchange(last, now, Relaxed, Relaxed)
                .is_err()
        {
            return;
        }
        let ms = |ns: &AtomicU64| ns.load(Relaxed) as f64 / 1e6;
        log(format_args!(
            "[fs] up to {:.1} s: {} opens {:.0} ms, {} reads {:.1} MB {:.0} ms (host time in open / pread, all threads)",
            super::since_start(now),
            self.opens.load(Relaxed),
            ms(&self.open_ns),
            self.reads.load(Relaxed),
            self.bytes.load(Relaxed) as f64 / 1_048_576.0,
            ms(&self.read_ns)
        ));
    }
}

/// So far, for the [longframe] line (`rt-nvn` `host/frame.rs`).
///
/// # Safety
/// The pointers are null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dm_fs_time(open_ns: *mut u64, read_ns: *mut u64, bytes: *mut u64) {
    for (to, from) in [
        (open_ns, &COST.open_ns),
        (read_ns, &COST.read_ns),
        (bytes, &COST.bytes),
    ] {
        if !to.is_null() {
            // SAFETY: the caller's contract.
            unsafe { to.write(from.load(Relaxed)) };
        }
    }
}

// ---------- Open files ----------

/// Tells the scheduler that a save is asked for, before any lock is taken (issue #299).
fn ask_for_save(path: &[u8]) {
    if is_save(&path[..fs_paths::mount_len(path)]) {
        dm_thread_save_request();
    }
}

pub unsafe extern "C" fn open(out: *mut u64, path: *const c_char, mode: c_int) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's path, and its room for a handle.
    let (path, handle) = unsafe { (text(path), &mut *out) };
    if let Some(fd) = labels::open(path, mode) {
        MODES[fd as usize].store(mode as u8, Relaxed);
        *handle = super::out(fd as u64);
        return OK;
    }
    open_file(handle, path, mode)
}

pub fn open_file(handle: &mut u64, path: &[u8], mode: c_int) -> u32 {
    let start = now_ns();
    if let Some(found) = on_image(path) {
        return match found {
            Ok((reader, entry)) => open_in_image(handle, path, mode, reader, entry),
            Err(e) => answer("open", path, e),
        };
    }
    ask_for_save(path);
    let writes = mode & WRITE_OR_APPEND != 0;
    let mut locked = lock(&super::mounts::TABLE);
    let table = table(&mut locked);
    let why = if writes { For::Writing } else { For::Reading };
    let host = match table.find(path, why) {
        Ok(Found {
            path: host,
            read_only,
        }) => {
            if writes && read_only {
                return read_only_mount(&host);
            }
            host
        }
        Err((libc::ENOENT, false)) if writes => match table.copy_up(path) {
            Ok(host) => host,
            Err(e) => return refused(table, "path", path, e),
        },
        Err((e, _)) if writes => return refused(table, "path", path, e),
        Err((e, _)) => return answer("path", path, e),
    };
    let flags = match (writes, mode & READ != 0) {
        (true, true) => libc::O_RDWR,
        (true, false) => libc::O_WRONLY,
        _ => libc::O_RDONLY,
    };
    let fd = match sys::open(&host, flags) {
        Ok(fd) => fd,
        Err(e) if writes => return refused(table, "open", path, e),
        Err(e) => return answer("open", &host, e),
    };
    if sys::fstat(fd).is_ok_and(|e| e.is_dir) {
        let _ = sys::close(fd);
        return PATH_NOT_FOUND;
    }
    let Some(kept) = MODES.get(fd as usize) else {
        die(format_args!("fd beyond the table"));
    };
    kept.store(mode as u8, Relaxed);
    *handle = out(fd as u64);
    let on = |m: &&super::mounts::Mount| m.txn.is_some() && matches(m, path);
    save::set_file(fd as u64, table.mounts.iter().find(on).and_then(|m| m.txn));
    log_reads::opened(fd as u32, path);
    COST.opened(start);
    if verbose() {
        log(format_args!(
            "fs open [{:.2}s] {} mode={mode} → fd {fd}",
            clock_s(),
            show(path)
        ));
    }
    OK
}

fn open_in_image(handle: &mut u64, path: &[u8], mode: c_int, reader: Reader, k: u64) -> u32 {
    let entry = reader.view().entry(k);
    if !entry.is_file {
        return PATH_NOT_FOUND;
    }
    if mode & WRITE_OR_APPEND != 0 {
        return read_only_mount(path);
    }
    // A damaged file is named once, at its first open.
    if entry.has(FLAG_DAMAGED)
        && entry.flags().fetch_or(FLAG_REPORTED, Relaxed) & FLAG_REPORTED == 0
    {
        log(format_args!(
            "[RED] fs {} is marked damaged in its image (it failed a hash check when the image was made); its bytes may be wrong",
            show(path)
        ));
    }
    let Some(k) = reader.view().serve(k, path) else {
        return PATH_NOT_FOUND;
    };
    let entry = reader.view().entry(k);
    if entry.has(FLAG_ZSTD) {
        // A package's compressed file: decompressed now, held until CloseFile.
        match reader.view().pin(&entry) {
            Ok(bytes) => bytes.keep(),
            Err(why) => {
                log(format_args!(
                    "[RED] fs {}: cannot decompress it from {}: {why}",
                    show(path),
                    reader.view().what().to_string_lossy()
                ));
                return FAIL;
            }
        }
    }
    let kept = reader.keep(k);
    *handle = out(kept);
    log_reads::opened_in_image(image::log_key(kept), path);
    if verbose() {
        log(format_args!(
            "fs open [{:.2}s] {} mode={mode} → image entry {k}",
            clock_s(),
            show(path)
        ));
    }
    OK
}

fn read_only_mount(path: &[u8]) -> u32 {
    log(format_args!(
        "fs write to a read-only mount: {}",
        show(path)
    ));
    FAIL
}

/// A handle's descriptor. The null handle, which a game keeps using after a failed open, is stdin and never a file the game opened.
/// Closed or out-of-range handles are also rejected so a stale handle cannot touch a recycled descriptor or alias `MODES`/`FILES` via `& 0xffff`.
fn descriptor(handle: u64) -> Option<c_int> {
    let handle = incoming(handle);
    if handle == 0 || image::is_handle(handle) {
        return None;
    }
    let fd = usize::try_from(handle).ok()?;
    (fd < DESCRIPTORS && MODES[fd].load(Relaxed) != 0).then_some(fd as c_int)
}

fn log_bad_fd(op: &str, raw_handle: u64, reason: &str, errno: Option<c_int>) {
    static SHOWN: AtomicU32 = AtomicU32::new(0);
    if SHOWN.fetch_add(1, Relaxed) >= 8 {
        return;
    }
    let h = incoming(raw_handle);
    let mode = usize::try_from(h)
        .ok()
        .filter(|&i| i < DESCRIPTORS)
        .map(|i| MODES[i].load(Relaxed));
    let has_txn = !image::is_handle(h) && save::of_file(h).is_some();
    match errno {
        Some(e) => log(format_args!(
            "fs {op}: {reason} handle={raw_handle:#x} decoded={h:#x} mode={mode:?} save_txn={has_txn} errno={e}"
        )),
        None => log(format_args!(
            "fs {op}: {reason} handle={raw_handle:#x} decoded={h:#x} mode={mode:?} save_txn={has_txn}"
        )),
    }
}

pub unsafe extern "C" fn read(
    got: *mut usize,
    handle: u64,
    off: i64,
    to: *mut c_void,
    size: usize,
) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's room for the count.
    let got = unsafe { &mut *got };
    let handle = incoming(handle);
    if handle == 0 {
        *got = 0;
        return FAIL;
    }
    if !image::is_handle(handle) {
        if save::of_file(handle).is_some() {
            dm_thread_save_request();
        }
        let of = log_reads::Of::File(handle as u32);
        // SAFETY: the game's buffer.
        return unsafe { read_descriptor(got, handle as c_int, 0, off, to, size, of) };
    }
    let Some((reader, k)) = Reader::of(handle) else {
        *got = 0;
        return FAIL;
    };
    let entry = reader.view().entry(k);
    // Never past the file's end.
    let size = match u64::try_from(off) {
        Ok(off) if off < entry.size => (entry.size - off).min(size as u64) as usize,
        _ => 0,
    };
    let of = log_reads::Of::Image(image::log_key(handle));
    if entry.has(FLAG_ZSTD) {
        // Its decompressed bytes, held by the open, and once more for this read, in case the game reads a closed handle.
        let start = now_ns();
        let bytes = match reader.view().pin(&entry) {
            Ok(bytes) => bytes,
            Err(why) => {
                log(format_args!(
                    "[RED] fs ReadFile: cannot decompress a file of {}: {why}",
                    reader.view().what().to_string_lossy()
                ));
                return FAIL;
            }
        };
        prepare(to, size);
        if size != 0 {
            // SAFETY: inside the file's bytes, into the game's buffer.
            unsafe { to.copy_from_nonoverlapping(bytes.bytes.add(off as usize).cast(), size) };
        }
        *got = size;
        COST.read(start, size);
        return OK;
    }
    if entry.has(FLAG_NSP | crate::nup_image::NX) {
        // SAFETY: the game's buffer, and a range inside the file.
        return unsafe { read_dump(got, &reader, &entry, off, to, size, of) };
    }
    // SAFETY: the game's buffer.
    unsafe {
        read_descriptor(
            got,
            reader.view().descriptor(),
            entry.at as i64,
            off,
            to,
            size,
            of,
        )
    }
}

/// How often in a row a read whose buffer the graphics write-protected again is tried without a byte of progress.
const TRIES: u32 = 8;

/// A file of the dumps or an NX view: its bytes come from the section reader, decrypted, patched and decompressed as they are read, by any number of threads at
/// once. A read that fails (the dump gone, a damaged block) is a red line, the first eight times.
unsafe fn read_dump(
    got: &mut usize,
    reader: &Reader,
    entry: &image::Entry,
    off: i64,
    to: *mut c_void,
    size: usize,
    of: log_reads::Of,
) -> u32 {
    let start = now_ns();
    prepare(to, size);
    let mut again = 0;
    // SAFETY: the caller's.
    while !unsafe { reader.view().read_dump(entry, off as u64, to, size) } {
        if errno() == libc::EFAULT && again < TRIES {
            again += 1;
            prepare(to, size);
            continue;
        }
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 8 {
            if entry.has(crate::nup_image::NX) {
                let e = errno();
                log(format_args!(
                    "[RED] fs ReadFile: cannot read {size} bytes at {off} of {} (NX, errno={e})",
                    reader.view().what().to_string_lossy()
                ));
                return FAIL;
            }
            // SAFETY: this thread's last message.
            let why = unsafe { std::ffi::CStr::from_ptr(crate::nsp::pn_nsp_last_error()) };
            log(format_args!(
                "[RED] fs ReadFile: cannot read {size} bytes at {off} of a file of the dumps ({}): {}",
                reader.view().describe().to_string_lossy(),
                why.to_string_lossy()
            ));
        }
        return FAIL;
    }
    *got = size;
    COST.read(start, size);
    log_reads::read(of, off, size, to, false);
    OK
}

unsafe extern "C" {
    fn plat_mem_region(
        address: u64,
        start: *mut u64,
        size: *mut u64,
        protection: *mut c_int,
    ) -> c_int;
}

/// pread(2) into the game's memory. The buffer may be a texture pool's page the graphics layer write-protected: the kernel answers EFAULT where the
/// game's own write would fault, so the pages are made writable and marked dirty first. The graphics protect tracked pages again after each
/// upload, so a page can be read-only again by the time pread writes it; the rest is prepared again and read on. Monster Train 2 at 60 fps
/// lost one read this way in two of three runs.
unsafe fn read_descriptor(
    got: &mut usize,
    fd: c_int,
    base: i64,
    off: i64,
    to: *mut c_void,
    size: usize,
    of: log_reads::Of,
) -> u32 {
    let start = now_ns();
    prepare(to, size);
    let (mut done, mut again) = (0, 0);
    while done < size {
        let at = base.wrapping_add(off).wrapping_add(done as i64);
        let rest = to.wrapping_byte_add(done);
        // SAFETY: the game's buffer; the kernel refuses what is not writable.
        let r = unsafe { libc::pread(fd, rest, size - done, at) };
        match usize::try_from(r) {
            Ok(0) => break,
            Ok(n) => {
                done += n;
                again = 0; // a large read may lose its pages at many places (#1444)
            }
            Err(_) => match errno() {
                libc::EINTR => {}
                libc::EFAULT if again < TRIES => {
                    again += 1;
                    static SAID: AtomicBool = AtomicBool::new(false);
                    if !SAID.swap(true, Relaxed) {
                        log(format_args!(
                            "[fs] ReadFile into {to:p}+{}: the destination was write-protected again during the read, prepared again at +{} (first case)",
                            Hex(size as u64),
                            Hex(done as u64)
                        ));
                    }
                    prepare(rest, size - done);
                }
                e => {
                    if e == libc::EFAULT {
                        say_region(to, size, done);
                    }
                    return answer("pread", b"fd", e);
                }
            },
        }
    }
    *got = done;
    COST.read(start, done);
    let (log_reads::Of::File(shown) | log_reads::Of::Image((_, shown))) = of;
    log_reads::read(of, off, done, to, true);
    if verbose() {
        meter(shown, off, done);
    }
    OK
}

/// The buffer is not writable memory: where, and what its region allows.
fn say_region(to: *mut c_void, size: usize, done: usize) {
    let at = to.addr() as u64 + done as u64;
    let (mut start, mut len, mut protection) = (at, 0, -1);
    // SAFETY: room for the answers.
    let none = unsafe { plat_mem_region(at, &mut start, &mut len, &mut protection) } != 0;
    log(format_args!(
        "[RED] fs ReadFile into {to:p}+{} failed at +{} (EFAULT): VM region {}+{} protection {}{}",
        Hex(size as u64),
        Hex(done as u64),
        Hex(start),
        Hex(len),
        if none { -1 } else { protection },
        if none { " (none)" } else { "" }
    ));
}

/// With `DM_FS`, a line for every 64 MiB and every 1000 reads.
fn meter(fd: u32, off: i64, got: usize) {
    static READ: Mutex<(u64, u64, u64)> = Mutex::new((0, 0, 64 << 20));
    let mut read = lock(&READ);
    let (n, bytes, next) = &mut *read;
    *n += 1;
    *bytes += got as u64;
    let more = *bytes >= *next;
    if more || *n % 1000 == 0 {
        log(format_args!(
            "fs read total: {n} reads {:.1} MiB (this one: fd {fd} offset {} length {})",
            *bytes as f64 / 1_048_576.0,
            Hex(off as u64),
            Hex(got as u64)
        ));
        if more {
            *next += 64 << 20;
        }
    }
}

pub unsafe extern "C" fn read_option(
    got: *mut usize,
    handle: u64,
    off: i64,
    to: *mut c_void,
    size: usize,
    _option: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { read(got, handle, off, to, size) }
}

/// Without a count the read must be whole: one that ends at the file's end is a failure.
pub unsafe extern "C" fn read_exact(handle: u64, off: i64, to: *mut c_void, size: usize) -> u32 {
    let mut got = 0;
    // SAFETY: the game's.
    let r = unsafe { read(&mut got, handle, off, to, size) };
    if r == OK && got != size {
        log(format_args!(
            "fs ReadFile short read: fd {} offset {off} wanted {size} got {got}",
            incoming(handle) as c_int
        ));
        return FAIL;
    }
    r
}

/// SDK 6.4.0.
pub unsafe extern "C" fn read_exact_option(
    handle: u64,
    off: i64,
    to: *mut c_void,
    size: usize,
    _option: *const c_void,
) -> u32 {
    // SAFETY: the game's.
    unsafe { read_exact(handle, off, to, size) }
}

pub unsafe extern "C" fn write(
    handle: u64,
    off: i64,
    from: *const c_void,
    size: usize,
    _option: *const c_void,
) -> u32 {
    dm_thread_service_request();
    let Some(fd) = descriptor(handle) else {
        let h = incoming(handle);
        if h != 0 && !image::is_handle(h) {
            log_bad_fd("write", handle, "closed or invalid handle", None);
        }
        return FAIL;
    };
    let txn = save::of_file(incoming(handle));
    if txn.is_some() {
        dm_thread_save_request();
    }
    let _writing = txn.map(save::Txn::write);
    let failed = |op, e| {
        if let Some(txn) = txn {
            txn.fail(e);
        }
        answer(op, b"fd", e)
    };
    if let Some(Err(e)) = txn.map(save::note_write) {
        return failed("pwrite (injected)", e);
    }
    let mut put = 0;
    while put < size {
        let at = off.wrapping_add(put as i64);
        // SAFETY: the game's buffer.
        let r = unsafe { libc::pwrite(fd, from.byte_add(put), size - put, at) };
        match usize::try_from(r) {
            Ok(0) => return failed("pwrite (wrote 0 bytes)", libc::ENOSPC),
            Ok(n) => put += n,
            Err(_) => match errno() {
                libc::EINTR => {}
                e => {
                    // On Linux, pwrite on an open O_RDONLY fd returns EBADF; log only unexpected EBADF on writable handles.
                    if e == libc::EBADF
                        && (MODES[fd as usize].load(Relaxed) as c_int & WRITE_OR_APPEND) != 0
                    {
                        log_bad_fd("pwrite", handle, "EBADF", Some(e));
                    }
                    return failed("pwrite", e);
                }
            },
        }
    }
    OK
}

pub unsafe extern "C" fn size(size: *mut i64, handle: u64) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's room for a size.
    let size = unsafe { &mut *size };
    let handle = incoming(handle);
    if handle == 0 {
        return FAIL;
    }
    if image::is_handle(handle) {
        let Some((reader, k)) = Reader::of(handle) else {
            return FAIL;
        };
        *size = reader.view().entry(k).size as i64;
        return OK;
    }
    if save::of_file(handle).is_some() {
        dm_thread_save_request();
    }
    match sys::fstat(handle as c_int) {
        Ok(entry) => *size = entry.size,
        Err(e) => return answer("fstat", b"fd", e),
    }
    OK
}

pub extern "C" fn set_size(handle: u64, size: i64) -> u32 {
    dm_thread_service_request();
    let Some(fd) = descriptor(handle) else {
        let h = incoming(handle);
        if h != 0 && !image::is_handle(h) {
            log_bad_fd("set_size", handle, "closed or invalid handle", None);
        }
        return FAIL;
    };
    let txn = save::of_file(incoming(handle));
    if txn.is_some() {
        dm_thread_save_request();
    }
    let _writing = txn.map(save::Txn::write);
    match sys::truncate(fd, size) {
        Ok(()) => OK,
        Err(e) => {
            if let Some(txn) = txn {
                txn.fail(e);
            }
            if e == libc::EBADF {
                log_bad_fd("ftruncate", handle, "EBADF", Some(e));
            }
            answer("ftruncate", b"fd", e)
        }
    }
}

/// The host's writes are in the page cache already.
pub extern "C" fn flush(handle: u64) -> u32 {
    dm_thread_service_request();
    if descriptor(handle).is_some() && save::of_file(incoming(handle)).is_some() {
        dm_thread_save_request();
    }
    OK
}

pub extern "C" fn close(handle: u64) {
    dm_thread_service_request();
    let Some(fd) = descriptor(handle) else {
        if let Some((reader, k)) = Reader::of(incoming(handle)) {
            let entry = reader.view().entry(k);
            if entry.has(FLAG_ZSTD) {
                reader.view().unpin(&entry);
            }
            reader.close_file();
        }
        return;
    };
    let handle = incoming(handle);
    if save::of_file(handle).is_some() {
        dm_thread_save_request();
    }
    MODES[handle as usize & 0xffff].store(0, Relaxed);
    save::set_file(handle, None);
    let _ = sys::close(fd);
}

pub extern "C" fn open_mode(handle: u64) -> c_int {
    let handle = incoming(handle);
    if image::is_handle(handle) {
        return READ;
    }
    MODES[handle as usize & 0xffff].load(Relaxed).into()
}

// ---------- The entries of a mount ----------

/// A change under the path lock, with the host's path of the entry.
fn change(path: &[u8], why: For, then: impl FnOnce(&mut Table, &Found) -> u32) -> u32 {
    let mut locked = lock(&super::mounts::TABLE);
    let table = table(&mut locked);
    match table.find(path, why) {
        Ok(found) => then(table, &found),
        Err((e, _)) => refused(table, "path", path, e),
    }
}

/// A change to an entry that is there.
fn change_entry(path: &[u8], op: &str, then: impl FnOnce(&[u8]) -> Sys) -> u32 {
    change(path, For::Writing, |table, found| {
        if found.read_only {
            return read_only_mount(&found.path);
        }
        match then(&found.path) {
            Ok(()) => OK,
            Err(e) => refused(table, op, path, e),
        }
    })
}

/// A new entry. One that is there is answered on a read-only mount too: it is the only failure the game knows, as a console's save storage never
/// fails to write; with another it goes on with a null handle.
fn create(
    path: *const c_char,
    make: impl FnOnce(&[u8], &[u8]) -> Result<(), (&'static str, c_int)>,
) -> u32 {
    dm_thread_service_request();
    // SAFETY: null or the game's path.
    let path = unsafe { text(path) };
    match on_image(path) {
        Some(Ok(_)) => return PATH_EXISTS,
        Some(Err(_)) => return FAIL,
        None => {}
    }
    ask_for_save(path);
    change(path, For::Creating, |table, found| {
        if found.read_only {
            return if exists(&found.path) {
                PATH_EXISTS
            } else {
                read_only_mount(&found.path)
            };
        }
        if table.seen_on_card(path) {
            return PATH_EXISTS;
        }
        match make(&found.path, path) {
            Ok(()) => OK,
            Err((op, e)) => refused(table, op, path, e),
        }
    })
}

pub unsafe extern "C" fn create_file(path: *const c_char, size: i64) -> u32 {
    create(path, |host, path| {
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let fd = sys::open(host, flags).map_err(|e| ("create", e))?;
        let sized = sys::truncate(fd, size);
        let _ = sys::close(fd);
        sized
            .and_then(|()| set_guest_name(host, path))
            .map_err(|e| {
                let _ = sys::unlink(host);
                ("create", e)
            })
    })
}

pub unsafe extern "C" fn create_folder(path: *const c_char) -> u32 {
    create(path, |host, path| {
        sys::mkdir(host).map_err(|e| ("mkdir", e))?;
        set_guest_name(host, path).map_err(|e| {
            let _ = sys::rmdir(host);
            ("mkdir name", e)
        })
    })
}

/// The path of a call that changes an entry.
unsafe fn asked<'a>(path: *const c_char) -> &'a [u8] {
    dm_thread_service_request();
    // SAFETY: null or the game's path.
    let path = unsafe { text(path) };
    ask_for_save(path);
    path
}

pub unsafe extern "C" fn delete_file(path: *const c_char) -> u32 {
    // SAFETY: the game's path.
    change_entry(unsafe { asked(path) }, "unlink", sys::unlink)
}

/// The root of a mount is not deleted, as on a console; before the mount is asked whether it can be written.
fn delete_folder(path: &[u8], then: impl FnOnce(&mut Table, &[u8]) -> u32) -> u32 {
    change(path, For::Writing, |table, found| {
        let root = fs_paths::delete_dir(path);
        if root != 0 {
            log(format_args!(
                "fs: {} is the root of a mount and is not deleted, as on a console",
                show(path)
            ));
            return root;
        }
        if found.read_only {
            return read_only_mount(&found.path);
        }
        then(table, &found.path)
    })
}

pub unsafe extern "C" fn delete_tree(path: *const c_char) -> u32 {
    // SAFETY: the game's path.
    let path = unsafe { asked(path) };
    delete_folder(path, |table, host| match rm_tree(host) {
        Ok(()) => OK,
        Err(e) => refused(table, "rmtree", path, e),
    })
}

/// An empty folder (SDK 11, Metroid Dread).
pub unsafe extern "C" fn delete_empty_folder(path: *const c_char) -> u32 {
    // SAFETY: the game's path.
    let path = unsafe { asked(path) };
    delete_folder(path, |table, host| match sys::rmdir(host) {
        Ok(()) => OK,
        Err(libc::ENOTEMPTY | libc::EEXIST) => DIRECTORY_NOT_EMPTY,
        Err(e) => refused(table, "rmdir", path, e),
    })
}

/// The folder itself stays (13 Sentinels).
pub unsafe extern "C" fn empty_folder(path: *const c_char) -> u32 {
    // SAFETY: the game's path.
    change_entry(unsafe { asked(path) }, "cleandir", empty_dir)
}

fn rename_entry(from: &[u8], to: &[u8]) -> u32 {
    change(from, For::Writing, |table, found| {
        let host = &found.path;
        if found.read_only {
            return read_only_mount(host);
        }
        let target = match table.find(to, For::Creating) {
            Ok(target) => target,
            Err((e, _)) => return refused(table, "rename path", to, e),
        };
        if exists(&target.path) || table.seen_on_card(to) {
            return PATH_EXISTS;
        }
        if target.read_only {
            return read_only_mount(host);
        }
        let renamed = if is_root(&table.mounts, host) {
            Err(libc::EBUSY)
        } else {
            sys::rename(host, &target.path)
        };
        if let Err(e) = renamed {
            super::note_refused(table, to, e);
            return refused(table, "rename", from, e);
        }
        let named = if save::test_fail("guestname") {
            Err(libc::ENOSPC)
        } else {
            set_guest_name(&target.path, to)
        };
        let Err(e) = named else {
            return OK;
        };
        let back = if save::test_fail("renameback") {
            Err(libc::ENOSPC)
        } else {
            sys::rename(&target.path, host)
        };
        if let Err(e) = back {
            log(format_args!(
                "[RED] fs rename: writing the name metadata failed and so did the rollback errno={e}: {} stays at the new path; a save it is in refuses its next Commit",
                show(&target.path)
            ));
        }
        for host in [host, &target.path] {
            if let Some(txn) = table.transaction_of(host) {
                save::TXNS[txn].fail(e);
            }
        }
        answer(
            "rename name",
            &target.path,
            if e == 0 { libc::EIO } else { e },
        )
    })
}

unsafe fn asked_both<'a>(from: *const c_char, to: *const c_char) -> (&'a [u8], &'a [u8]) {
    dm_thread_service_request();
    // SAFETY: null or the game's paths.
    let (from, to) = unsafe { (text(from), text(to)) };
    let on_save = |path: &[u8]| is_save(&path[..fs_paths::mount_len(path)]);
    if on_save(from) || on_save(to) {
        dm_thread_save_request();
    }
    (from, to)
}

pub unsafe extern "C" fn rename_file(from: *const c_char, to: *const c_char) -> u32 {
    // SAFETY: the game's paths.
    let (from, to) = unsafe { asked_both(from, to) };
    rename_entry(from, to)
}

/// The Great Ace Attorney Chronicles (SDK 10). A folder carries its guest name as a file does.
pub unsafe extern "C" fn rename_folder(from: *const c_char, to: *const c_char) -> u32 {
    // SAFETY: the game's paths.
    let (from, to) = unsafe { asked_both(from, to) };
    let r = fs_paths::rename_dir(from, to);
    // (not mounted: rename_entry says so)
    if r != 0 && path_mounted(from) && path_mounted(to) {
        return r;
    }
    rename_entry(from, to)
}

pub unsafe extern "C" fn entry_type(kind: *mut c_int, path: *const c_char) -> u32 {
    dm_thread_service_request();
    // SAFETY: the game's path, and its room for the answer.
    let (path, kind) = unsafe { (text(path), &mut *kind) };
    let is_file = match on_image(path) {
        Some(Err(e)) => return answer("stat", path, e),
        Some(Ok((reader, k))) => {
            // A damaged file with no other in its place is "not found" here too.
            if reader.view().serve(k, path).is_none() {
                return PATH_NOT_FOUND;
            }
            reader.view().entry(k).is_file
        }
        None => {
            ask_for_save(path);
            let mut locked = lock(&super::mounts::TABLE);
            let host = match table(&mut locked).find(path, For::Reading) {
                Ok(found) => found.path,
                Err((e, _)) => return answer("path", path, e),
            };
            match sys::stat(&host) {
                Ok(entry) => !entry.is_dir,
                Err(e) => return answer("stat", &host, e),
            }
        }
    };
    *kind = c_int::from(is_file);
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempFile {
        path: PathBuf,
        bytes: Vec<u8>,
    }

    impl TempFile {
        fn new(tag: &str) -> Self {
            let name = format!("pn-fs-files-{}-{tag}", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, b"seed").unwrap();
            let bytes = path.to_str().unwrap().as_bytes().to_vec();
            Self { path, bytes }
        }

        fn open(&self, flags: c_int) -> c_int {
            sys::open(&self.bytes, flags).unwrap()
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    #[test]
    fn descriptor_rejects_null_closed_and_out_of_range() {
        let tmp = TempFile::new("reject");
        let fd = tmp.open(libc::O_RDWR);
        MODES[fd as usize].store((READ | WRITE_OR_APPEND) as u8, Relaxed);

        assert_eq!(descriptor(out(0)), None);
        assert_eq!(descriptor(out(1 << 58)), None);
        assert_eq!(descriptor(out(DESCRIPTORS as u64 + fd as u64)), None);
        assert_eq!(descriptor(out(fd as u64)), Some(fd));

        // Clear the mode slot directly: `close()` calls `dm_thread_service_request()`,
        // which is a trap stub in `c-services` unit tests (`stand_ins.rs`).
        MODES[fd as usize].store(0, Relaxed);
        assert_eq!(descriptor(out(fd as u64)), None);
        let _ = sys::close(fd);
    }
}
